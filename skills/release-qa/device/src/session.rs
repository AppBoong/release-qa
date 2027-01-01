//! One open session with a phone: runs the commands, and keeps them inside the app under test.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    io::Write,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, anyhow, bail};
use serde_json::json;
use tokio::time::{sleep, timeout};

use crate::{
    args::Args,
    display::Display,
    hands::{self, Button, Hands},
    keyboard::{self, Stroke},
    phone::Phone,
    screen::{Element, Screen},
};

const READ_LIMIT: Duration = Duration::from_secs(25);
/// A reading older than this is checked against the phone before something is touched by it.
const FRESH: Duration = Duration::from_secs(3);

pub struct Setup {
    pub udid: String,
    /// The app under test first, then others the test may also touch.
    pub apps: Vec<String>,
    pub evidence: Option<PathBuf>,
}

/// The last reading, and what it was read from.
struct Seen {
    screen: Screen,
    display: Display,
    at: Instant,
}

pub struct Session {
    setup: Setup,
    /// The names of `setup.apps` as the phone shows them.
    names: Vec<String>,
    phone: Option<Phone>,
    hands: Option<Hands>,
    /// Gone as soon as something is done to the phone.
    seen: Option<Seen>,
    owners: HashMap<i64, String>,
    scenario: String,
    /// Set from outside to end a command before its next touch or key.
    stop: Rc<Cell<bool>>,
}

enum Input<'a> {
    Tap { at: (f64, f64), hold: Duration, times: u32 },
    Swipe { from: (f64, f64), to: (f64, f64), time: Duration },
    Keys(&'a [Stroke]),
    Press(Button),
}

fn is_system(owner: &str) -> bool {
    matches!(owner, "SpringBoard" | "com.apple.springboard")
}

/// Processes that draw a part of an app which belongs to the app: web pages and the keyboard.
fn is_part_of_app(owner: &str) -> bool {
    owner.contains("WebContent") || owner.starts_with("InputUI")
}

/// Whether a system screen is an alert about the app under test. The phone reads such an alert
/// without the app behind it, just like the person's home screen, so it has to be recognised: a
/// few things in a card in the middle, with a text that names the app, and buttons.
fn is_alert_of(screen: &Screen, names: &[String]) -> bool {
    let named = |e: &Element| e.role != "button" && names.iter().any(|n| !n.is_empty() && e.label.contains(n.as_str()));
    let plain_button = |e: &Element| e.role == "button" && (e.identifier.is_empty() || e.identifier.starts_with("kTCCService"));
    let in_card = |e: &Element| {
        e.frame.is_some_and(|f| f.x >= 24.0 && f.x + f.w <= screen.width - 24.0 && f.y > screen.height * 0.12)
    };
    let all = &screen.elements;
    all.len() <= 15
        && all.iter().all(in_card)
        && all.iter().any(named)
        && all.iter().any(plain_button)
        && all.iter().filter(|e| e.role == "button").all(plain_button)
}

/// Something shown in the app that isn't the app's: a share sheet, a photo picker. Where its
/// parts are is told from its own corner, not the screen's.
fn is_guest(screen: &Screen, owners: &HashMap<i64, String>, apps: &[String], pid: i64) -> bool {
    let owner = owners.get(&pid).map_or("unknown", String::as_str);
    !screen.applications.contains(&pid) && !apps.iter().any(|a| a == owner) && !is_part_of_app(owner)
}

/// Whether a touch may go to the phone now. `target` is the element's process, if one is meant.
/// `system` also lets it go to a system alert, and to a sheet another process shows in the app.
fn allowed(screen: &Screen, owners: &HashMap<i64, String>, apps: &[String], names: &[String], system: bool, target: Option<i64>) -> Result<()> {
    let owner = |p: i64| owners.get(&p).map_or("unknown", String::as_str);
    let ours = |p: i64| apps.iter().any(|a| a == owner(p));
    let Some(first) = screen.applications.first() else { bail!("nothing on the screen could be read: take a screenshot") };
    for p in screen.applications.iter().filter(|p| !ours(**p)) {
        let name = owner(*p);
        if !is_system(name) {
            bail!("{name} is in front, not the app under test ({})", apps.join(", "));
        }
        if !system {
            bail!("a system screen is in front, not the app under test. For an alert that belongs to the test, add --system");
        }
    }
    if !screen.applications.iter().any(|p| ours(*p)) && !is_alert_of(screen, names) {
        bail!(
            "the app under test is not on screen ({} is): open it with `launch`. If an alert of the test is showing, \
             ask the person to answer it",
            owner(*first)
        );
    }
    let guest = |p: i64| is_guest(screen, owners, apps, p);
    let other = match target {
        Some(p) => Some(p).filter(|p| guest(*p)),
        // A bare point could land on any of them.
        None => screen.elements.iter().map(|e| e.pid).find(|p| guest(*p)),
    };
    if let Some(p) = other.filter(|_| !system) {
        bail!("a part of the screen belongs to {}, not to the app under test. If it belongs to the test, add --system", owner(p));
    }
    Ok(())
}

impl Session {
    pub async fn open(setup: Setup) -> Result<Self> {
        if let Some(dir) = &setup.evidence {
            std::fs::create_dir_all(dir)?;
        }
        let mut phone = Phone::open(&setup.udid).await?;
        let names = phone.names(&setup.apps).await?;
        // A failed sweep is tried again with the first touch.
        let _ = hands::sweep(&mut phone).await;
        Ok(Self {
            setup,
            names,
            phone: Some(phone),
            hands: None,
            seen: None,
            owners: HashMap::new(),
            scenario: String::new(),
            stop: Rc::default(),
        })
    }

    pub fn stopper(&self) -> Rc<Cell<bool>> {
        self.stop.clone()
    }

    /// Lets go of the phone's screen, which also frees its camera. The next touch takes it again.
    pub async fn rest(&mut self) -> Result<()> {
        match (self.hands.take(), &mut self.phone) {
            (Some(h), Some(p)) => h.close(p).await,
            _ => Ok(()),
        }
    }

    pub async fn close(&mut self) -> Result<()> {
        let rested = self.rest().await;
        self.phone = None;
        rested
    }

    async fn phone(&mut self) -> Result<&mut Phone> {
        if self.phone.is_none() {
            self.hands = None;
            self.owners.clear();
            self.phone = Some(Phone::open(&self.setup.udid).await?);
        }
        Ok(self.phone.as_mut().expect("just opened"))
    }

    /// The display, if the phone is awake and unlocked.
    async fn awake(&mut self) -> Result<Display> {
        let phone = self.phone().await?;
        let d = phone.display().await?;
        if !d.lit || phone.locked().await {
            bail!("the phone is locked or its screen is off. Ask the person to unlock it; don't wake it yourself");
        }
        Ok(d)
    }

    fn interrupted(&self) -> Result<()> {
        if self.stop.get() { bail!("stopped") } else { Ok(()) }
    }

    async fn read(&mut self, limit: Duration, touched: bool, identifiers: bool) -> Result<Seen> {
        self.interrupted()?;
        let display = self.awake().await?;
        let dump = self.phone().await?.read(limit, touched, identifiers).await?;
        let screen = Screen::build(&dump, &display);
        let pids: HashSet<i64> = screen.applications.iter().chain(screen.elements.iter().map(|e| &e.pid)).copied().collect();
        let unknown: Vec<i64> = pids.into_iter().filter(|p| !self.owners.contains_key(p)).collect();
        if !unknown.is_empty() {
            let more = self.phone().await?.owners(&unknown).await?;
            self.owners.extend(more);
        }
        Ok(Seen { screen, display, at: Instant::now() })
    }

    /// Reads until two readings agree: frames taken while something slides in are wrong. After
    /// an input (`before`), the screen first gets a moment to begin changing.
    async fn settled(&mut self, before: Option<Screen>) -> Result<String> {
        self.seen = None;
        let began = Instant::now();
        let mut last = self.read(READ_LIMIT, before.is_some(), true).await?;
        let note = loop {
            let next = self.read(READ_LIMIT, false, true).await?;
            let still = next.screen.same_as(&last.screen);
            last = next;
            let changed = before.as_ref().is_none_or(|b| !last.screen.same_as(b));
            if still && changed {
                break "";
            }
            if still && began.elapsed() > Duration::from_millis(2500) {
                break "(nothing changed on screen)\n";
            }
            if began.elapsed() > Duration::from_secs(12) {
                break "(the screen is still changing)\n";
            }
        };
        let text = self.show(&last.screen);
        self.seen = Some(last);
        Ok(format!("{note}{text}"))
    }

    /// The screen as text. What belongs to the person, such as the home screen or another app,
    /// is named and not read out.
    fn show(&self, screen: &Screen) -> String {
        let owner = |p: i64| self.owners.get(&p).cloned().unwrap_or_else(|| format!("process {p}"));
        if screen.applications.is_empty() || self.allowed(screen, true, None).is_ok() {
            return screen.print(owner, |p| is_guest(screen, &self.owners, &self.setup.apps, p));
        }
        let front: Vec<String> = screen.applications.iter().map(|p| owner(*p)).collect();
        format!("front: {} (not the app under test, so its contents are not shown)\n", front.join(", "))
    }

    fn seen(&self) -> Result<&Seen> {
        self.seen.as_ref().ok_or_else(|| anyhow!("read the screen first: `qaphone screen`"))
    }

    fn allowed(&self, screen: &Screen, system: bool, target: Option<i64>) -> Result<()> {
        allowed(screen, &self.owners, &self.setup.apps, &self.names, system, target)
    }

    /// Makes sure the phone still shows what was read, with `target` where it was, and that it
    /// may be touched.
    async fn check(&mut self, system: bool, target: Option<&Element>) -> Result<Display> {
        let display = self.awake().await?;
        let seen = self.seen()?;
        let pid = target.map(|e| e.pid);
        self.allowed(&seen.screen, system, pid)?;
        if !seen.display.same_place(&display) {
            self.seen = None;
            bail!("the screen has turned since it was read: read it again");
        }
        if seen.at.elapsed() < FRESH {
            return Ok(display);
        }
        let apps = seen.screen.applications.clone();
        let now = self.read(READ_LIMIT, false, true).await?;
        let same = now.screen.applications == apps && now.display.same_place(&display) && target.is_none_or(|e| now.screen.still_has(e));
        let may = self.allowed(&now.screen, system, pid);
        let text = self.show(&now.screen);
        self.seen = Some(now);
        if !same {
            bail!("the screen has changed since it was read, so nothing was touched. It shows now:\n{text}");
        }
        may.map(|()| display)
    }

    /// Where `target` is: an element, or a bare point.
    fn aim(&self, target: &str) -> Result<((f64, f64), Option<Element>)> {
        let Seen { screen, display, .. } = self.seen()?;
        let point = target.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)));
        match (screen.find(target), point) {
            (Ok(e), _) if is_guest(screen, &self.owners, &self.setup.apps, e.pid) => {
                bail!("{target} belongs to another process, whose positions are not the screen's: take a screenshot and use x,y with --system")
            }
            (Ok(e), _) => Ok((screen.touch_point(e)?, Some(e.clone()))),
            (Err(_), Some(p)) if display.contains(p) => Ok((p, None)),
            (Err(_), Some(_)) => bail!("{target} is outside the {:.0}x{:.0} screen", display.width, display.height),
            (Err(e), None) => Err(e),
        }
    }

    /// Sends one input. After an error the input connection is ended, which lifts whatever may
    /// still be pressed.
    async fn perform(&mut self, display: &Display, input: Input<'_>) -> Result<()> {
        self.interrupted()?;
        self.seen = None;
        if self.hands.as_ref().is_some_and(|h| !h.alive()) {
            let _ = self.rest().await;
        }
        self.phone().await?;
        let phone = self.phone.as_mut().expect("just opened");
        if self.hands.is_none() {
            self.hands = Some(Hands::open(phone, display).await?);
        }
        let hands = self.hands.as_mut().expect("just opened");
        let done = match input {
            Input::Tap { at, hold, times } => hands.tap(display, at, hold, times).await,
            Input::Swipe { from, to, time } => hands.swipe(display, from, to, time).await,
            Input::Keys(strokes) => hands.keys(strokes, &self.stop).await,
            Input::Press(button) => hands.press(phone, button).await,
        };
        if done.is_err() {
            let _ = self.rest().await;
        }
        done
    }

    fn before(&self) -> Screen {
        self.seen.as_ref().map(|s| s.screen.clone()).unwrap_or_default()
    }

    /// The new screen after something was done. The deed stands even if reading it fails.
    async fn after(&mut self, before: Screen, note: &str) -> Result<String> {
        match self.settled(Some(before)).await {
            Ok(s) => Ok(format!("{note}{s}")),
            Err(e) => Ok(format!("{note}done, but the new screen could not be read: {e:#}\nDon't repeat the action before you have looked.\n")),
        }
    }

    pub async fn run(&mut self, line: Vec<String>) -> Result<String> {
        let began = Instant::now();
        let mut args = Args::new(line);
        let name = args.take("command")?;
        let mut did = String::new();
        let result = self.dispatch(&name, &mut args, &mut did).await;
        if did.is_empty() {
            did.clone_from(&name);
        }
        // What was typed can be a test password, and a mistake in the command repeats it.
        let error = result.as_ref().err().map(|e| match name.as_str() {
            "type" => "typing failed".to_string(),
            _ => format!("{e:#}").lines().next().unwrap_or_default().to_string(),
        });
        self.record(&did, error, began.elapsed());
        if result.is_err() {
            // When even a small question fails the connection is gone: start over next time.
            let gone = match &mut self.phone {
                Some(p) => p.display().await.is_err(),
                None => false,
            };
            if gone {
                let _ = self.close().await;
            }
        }
        result
    }

    async fn dispatch(&mut self, name: &str, args: &mut Args, did: &mut String) -> Result<String> {
        let system = args.flag("--system");
        match name {
            "status" => {
                args.end()?;
                let phone = self.phone().await?;
                let d = phone.display().await?;
                let state = if !d.lit { "off" } else if phone.locked().await { "locked" } else { "on" };
                let version = phone.version();
                let scenario = if self.scenario.is_empty() { "-" } else { &self.scenario };
                let apps = self.setup.apps.join(" ");
                Ok(format!("iOS {version}, screen {:.0}x{:.0} {state}, app {apps}, scenario {scenario}\n", d.width, d.height))
            }
            "scenario" => {
                self.scenario = args.take("scenario id")?;
                args.end()?;
                *did = format!("scenario {}", self.scenario);
                Ok(format!("steps now count for {}\n", self.scenario))
            }
            "screen" => {
                args.end()?;
                self.settled(None).await
            }
            "launch" => {
                let fresh = args.flag("--fresh");
                let app = args.optional().unwrap_or_else(|| self.setup.apps[0].clone());
                args.end()?;
                if !self.setup.apps.contains(&app) {
                    bail!("{app} is not part of this session ({})", self.setup.apps.join(", "));
                }
                *did = format!("launch {app}{}", if fresh { " from scratch" } else { "" });
                self.awake().await?;
                self.seen = None;
                self.phone().await?.launch(&app, fresh).await?;
                sleep(Duration::from_millis(800)).await;
                self.after(Screen::default(), "").await
            }
            "tap" => {
                let hold = args.number("--hold")?.unwrap_or(50).min(10_000);
                let times = if args.flag("--twice") { 2 } else { 1 };
                let target = args.take("element number, label or x,y")?;
                args.end()?;
                let (at, e) = self.aim(&target)?;
                let named = e.as_ref().map_or(String::new(), |e| format!(" {} {:?}", e.role, e.label));
                *did = format!("tap{named} at {:.0},{:.0}{}", at.0, at.1, if hold > 400 { " (long)" } else { "" });
                let d = self.check(system, e.as_ref()).await?;
                let before = self.before();
                self.perform(&d, Input::Tap { at, hold: Duration::from_millis(hold), times }).await?;
                let off = e.is_some_and(|e| !e.enabled);
                self.after(before, if off { "(that element says it is disabled)\n" } else { "" }).await
            }
            "swipe" => {
                let time = Duration::from_millis(args.number("--ms")?.unwrap_or(400).clamp(100, 5000));
                let (from, to) = (args.take("start x,y")?, args.take("end x,y")?);
                args.end()?;
                let ((from, _), (to, _)) = (self.aim(&from)?, self.aim(&to)?);
                *did = format!("swipe {:.0},{:.0} to {:.0},{:.0}", from.0, from.1, to.0, to.1);
                let d = self.check(system, None).await?;
                let before = self.before();
                self.perform(&d, Input::Swipe { from, to, time }).await?;
                self.after(before, "").await
            }
            "scroll" => {
                let until = args.value("--until")?;
                let inside = args.value("--in")?;
                let way = args.take("direction: down, up, left or right")?;
                args.end()?;
                *did = format!("scroll {way}{}", until.as_ref().map_or(String::new(), |u| format!(" until {u:?}")));
                self.scroll(&way, until, inside, system).await
            }
            "type" => {
                let text = args.take("text")?;
                *did = format!("type {} characters", text.chars().count());
                if args.end().is_err() {
                    bail!("put the whole text in quotes");
                }
                self.type_text(&text, system).await
            }
            "key" => {
                let key = args.take("key")?;
                args.end()?;
                *did = format!("key {key}");
                let stroke = keyboard::named(&key)?;
                let d = self.check(system, None).await?;
                let before = self.before();
                self.perform(&d, Input::Keys(&[stroke])).await?;
                self.after(before, "").await
            }
            "press" => {
                let name = args.take("button")?;
                args.end()?;
                *did = format!("press {name}");
                let button = Button::parse(&name)?;
                let d = self.awake().await?;
                let before = self.before();
                self.perform(&d, Input::Press(button)).await?;
                if button == Button::Lock {
                    self.rest().await?;
                    return Ok("the phone is locked now; the person has to unlock it\n".into());
                }
                self.after(before, "").await
            }
            "wait" => {
                let (shown, gone) = (args.value("--text")?, args.value("--gone")?);
                let within = Duration::from_secs(args.number("--within")?.unwrap_or(15).min(300));
                args.end()?;
                let (text, want) = match (shown, gone) {
                    (Some(t), None) => (t, true),
                    (None, Some(t)) => (t, false),
                    _ => bail!("wait needs either --text or --gone"),
                };
                *did = format!("wait until {text:?} is {}", if want { "shown" } else { "gone" });
                self.wait(&text, want, within).await
            }
            "shot" => {
                let name = args.take("name")?;
                args.end()?;
                let dir = self.setup.evidence.clone().ok_or_else(|| anyhow!("start the session with --evidence <folder> to keep screenshots"))?;
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)) {
                    bail!("a screenshot's name has only letters, digits, - and _");
                }
                // An unreadable screen may be photographed, to see why; another app's may not.
                if let Ok(now) = self.read(Duration::from_secs(8), false, true).await {
                    self.allowed(&now.screen, true, None)?;
                }
                self.awake().await?;
                let file = dir.join(format!("{name}.png"));
                *did = format!("screenshot {name}.png");
                if self.hands.is_some() {
                    // Touching blocks the camera; a camera screen needs a moment to come back.
                    self.rest().await?;
                    sleep(Duration::from_millis(1500)).await;
                }
                capture(&self.setup.udid, &file).await?;
                Ok(format!("{}\n", file.display()))
            }
            "fix-reader" => {
                args.end()?;
                self.seen = None;
                self.phone().await?.restart_reader().await?;
                sleep(Duration::from_secs(1)).await;
                Ok("the phone's screen-reading service was restarted; read the screen again\n".into())
            }
            _ => bail!("unknown command {name:?}; see `qaphone help`"),
        }
    }

    async fn wait(&mut self, text: &str, want: bool, within: Duration) -> Result<String> {
        self.seen = None;
        let began = Instant::now();
        // Something missing counts only when a second look agrees, and only while the app is there.
        let mut missing = false;
        loop {
            let left = within.saturating_sub(began.elapsed()).max(Duration::from_secs(4));
            let trouble = match self.read(left.min(READ_LIMIT), false, true).await {
                Ok(now) => {
                    let shown = now.screen.shows(text);
                    let ours = !now.screen.elements.is_empty() && self.allowed(&now.screen, true, None).is_ok();
                    let met = if want { shown } else { !shown && ours && missing };
                    missing = !shown && ours;
                    let list = self.show(&now.screen);
                    self.seen = Some(now);
                    if met {
                        return Ok(format!("after {:.1} s\n{list}", began.elapsed().as_secs_f64()));
                    }
                    None
                }
                Err(e) => {
                    self.interrupted()?;
                    missing = false;
                    Some(e)
                }
            };
            if began.elapsed() > within {
                if let Some(e) = trouble {
                    return Err(e);
                }
                let what = if want { "was not shown" } else { "was still there, or the app was not" };
                bail!("{text:?} {what} after {} s\n{}", within.as_secs(), self.show(&self.before()));
            }
        }
    }

    async fn scroll(&mut self, way: &str, until: Option<String>, inside: Option<String>, system: bool) -> Result<String> {
        const LIMIT: Duration = Duration::from_secs(150);
        let d = self.check(system, None).await?;
        // Where the finger moves, within the middle of the area, clear of the system's edges.
        let (x, y, w, h) = match &inside {
            None => (0.0, 0.0, d.width, d.height),
            Some(t) => {
                let f = self.seen()?.screen.find(t)?.frame.ok_or_else(|| anyhow!("its position is unknown"))?;
                (f.x, f.y, f.w, f.h)
            }
        };
        let at = |u: f64, v: f64| (x + w * u, y + h * v);
        let (from, to) = match way {
            "down" => (at(0.5, 0.72), at(0.5, 0.28)),
            "up" => (at(0.5, 0.28), at(0.5, 0.72)),
            "right" => (at(0.8, 0.5), at(0.2, 0.5)),
            "left" => (at(0.2, 0.5), at(0.8, 0.5)),
            _ => bail!("scroll down, up, left or right"),
        };
        let found = |s: &Session| until.as_ref().is_some_and(|t| s.seen.as_ref().is_some_and(|s| s.screen.shows(t)));
        if until.is_some() {
            let now = self.settled(None).await?;
            if found(self) {
                return Ok(now);
            }
        }
        let began = Instant::now();
        loop {
            let d = self.check(system, None).await?;
            let before = self.before();
            self.perform(&d, Input::Swipe { from, to, time: Duration::from_millis(450) }).await?;
            let now = self.settled(Some(before.clone())).await.map_err(|e| e.context("scrolled, but the new screen could not be read"))?;
            let Some(wanted) = &until else { return Ok(now) };
            if found(self) {
                return Ok(now);
            }
            if self.before().same_as(&before) {
                bail!("{wanted:?} was not found before the end\n{now}");
            }
            if began.elapsed() > LIMIT {
                bail!("{wanted:?} was not found within {} s\n{now}", LIMIT.as_secs());
            }
        }
    }

    /// Writes with the keys of a keyboard, and looks whether the field shows what was meant:
    /// autocorrection or another keyboard language can change it.
    async fn type_text(&mut self, text: &str, system: bool) -> Result<String> {
        let strokes = keyboard::text(text)?;
        let d = self.check(system, None).await?;
        let editing = |s: &Screen| s.elements.iter().find(|e| e.editing).cloned();
        let before = self.before();
        let Some(field) = editing(&before) else { bail!("no field is being edited: tap the field first") };
        self.perform(&d, Input::Keys(&strokes)).await?;
        let now = self.after(before, "").await?;
        let line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let note = match self.seen.as_ref().and_then(|s| editing(&s.screen)) {
            _ if field.role == "secure-field" => "(a password field: what it holds can't be checked)\n",
            Some(f) if line(&f.value).contains(&line(text)) || line(&f.label).contains(&line(text)) => "",
            _ => "(the field does not show the text as typed: autocorrection, a limit of the app, or the keyboard's language. \
                  For Korean, show the Korean keyboard once with the globe key, clear the field and type again)\n",
        };
        Ok(format!("{note}{now}"))
    }

    fn record(&self, did: &str, error: Option<String>, took: Duration) {
        let Some(dir) = &self.setup.evidence else { return };
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let line = json!({"at": at, "scenario": self.scenario, "did": did, "seconds": (took.as_secs_f64() * 10.0).round() / 10.0, "error": error});
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("steps.jsonl")) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// A screenshot by Apple's own tool.
async fn capture(udid: &str, file: &std::path::Path) -> Result<()> {
    let mut tool = tokio::process::Command::new("xcrun");
    tool.args(["devicectl", "device", "capture", "screenshot", "--timeout", "30", "--device", udid, "--destination"]);
    tool.arg(file).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = timeout(Duration::from_secs(45), tool.output()).await.map_err(|_| anyhow!("the screenshot took too long"))??;
    if !out.status.success() {
        bail!("devicectl could not take a screenshot: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Frame;

    fn element(pid: i64, role: &'static str, label: &str, identifier: &str, frame: [f64; 4]) -> Element {
        let [x, y, w, h] = frame;
        Element {
            role,
            label: label.into(),
            value: String::new(),
            identifier: identifier.into(),
            frame: Some(Frame { x, y, w, h }),
            enabled: true,
            selected: false,
            editing: false,
            pid,
        }
    }

    fn may(front: &[i64], elements: Vec<Element>, system: bool, target: Option<i64>) -> bool {
        let owners: HashMap<i64, String> = [
            (1, "com.example.app"),
            (2, "com.apple.mobilesafari"),
            (3, "SpringBoard"),
            (4, "com.apple.WebKit.WebContent"),
            (5, "SharingUIService"),
        ]
        .map(|(p, n)| (p, n.to_string()))
        .into();
        let screen = Screen { applications: front.to_vec(), elements, width: 420.0, height: 912.0 };
        allowed(&screen, &owners, &["com.example.app".to_string()], &["메모장".to_string()], system, target).is_ok()
    }

    fn ok(front: &[i64], parts: &[i64], system: bool, target: Option<i64>) -> bool {
        may(front, parts.iter().map(|p| element(*p, "button", "", "", [30.0, 300.0, 50.0, 50.0])).collect(), system, target)
    }

    #[test]
    fn only_the_app_under_test_may_be_touched() {
        assert!(ok(&[1], &[1], false, Some(1)) && ok(&[1], &[1], false, None));
        assert!(!ok(&[2], &[2], false, None) && !ok(&[2], &[2], true, None), "another app");
        assert!(!ok(&[9], &[], true, None) && !ok(&[], &[], true, None), "unknown");
        assert!(ok(&[1], &[1, 4], false, Some(4)) && ok(&[1], &[4], false, None), "a web page in the app");
    }

    #[test]
    fn a_guest_sheet_or_an_alert_over_the_app_needs_to_be_meant() {
        assert!(!ok(&[1, 3], &[3], false, None) && ok(&[1, 3], &[3], true, Some(3)));
        assert!(!ok(&[1], &[1, 5], false, None) && !ok(&[1], &[5], false, Some(5)));
        assert!(ok(&[1], &[1, 5], false, Some(1)) && ok(&[1], &[5], true, Some(5)));
    }

    #[test]
    fn system_reaches_an_alert_about_the_app_and_nothing_else_of_the_phone() {
        // As iOS 27.3 reads the question whether an app may send notifications.
        let alert = |name: &str| {
            vec![
                element(3, "text", &format!("‘{name}’에서 알림을 보내고자 합니다."), "", [80.0, 388.0, 260.0, 42.0]),
                element(3, "button", "허용 안 함", "", [66.0, 516.0, 140.0, 48.0]),
                element(3, "button", "허용", "", [214.0, 516.0, 140.0, 48.0]),
            ]
        };
        assert!(may(&[3], alert("메모장"), true, Some(3)) && !may(&[3], alert("메모장"), false, Some(3)));
        assert!(!may(&[3], alert("카카오톡"), true, Some(3)), "another app's alert");
        // A notification about the app, over the home screen.
        let mut banner = alert("메모장");
        banner[0].frame.as_mut().unwrap().y = 60.0;
        assert!(!may(&[3], banner, true, Some(3)));
        // The home screen with the app on it, the App Library, and a lock screen, which reads as empty.
        let mut home = alert("메모장");
        home.push(element(3, "button", "메모장", "메모장", [35.0, 805.0, 72.0, 72.0]));
        assert!(!may(&[3], home, true, None));
        assert!(!may(&[3], vec![element(3, "search-field", "", "dewey-search-field", [27.0, 96.0, 367.0, 48.0])], true, None));
        assert!(!may(&[3], vec![], true, None));
    }
}
