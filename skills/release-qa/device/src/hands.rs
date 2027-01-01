//! Fingers, side buttons and a keyboard.
//!
//! The phone takes touches from a Mac only while it shares its screen with that Mac, so a
//! [`Sharing`] stays open next to the input connection. Only sound is asked for, which costs next
//! to nothing and is thrown away.

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use idevice::{
    ReadWrite,
    core_device::{
        CallInfoBlob, build_screen_audio_offer, build_screen_video_offer, build_start_audio_parameters,
        build_start_video_parameters,
        hid::{
            ButtonState, DIGITIZER_SURFACE_MAIN_TOUCHSCREEN, IndigoHidClient, KeyboardUsage, TOUCHSCREEN_STATE_CONTACT,
            TOUCHSCREEN_STATE_RELEASE, UniversalHidServiceClient, build_touchscreen_report,
        },
    },
    xpc::{Dictionary, XPCObject},
};
use plist::Value;
use tokio::{task::JoinHandle, time::{sleep, timeout}};

use crate::{display::Display, home, keyboard::Stroke, phone::{Phone, ask}};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const DISPLAY_SERVICE: &str = "com.apple.coredevice.displayservice";
/// What Xcode's own screen sharing announces.
const FEATURES: u64 = 140;

struct Sharing {
    id: uuid::Uuid,
    last_packet: Rc<Cell<Option<Instant>>>,
    receiver: JoinHandle<()>,
}

impl Drop for Sharing {
    fn drop(&mut self) {
        // The receiver would keep the connection to the phone open, and the sharing with it.
        self.receiver.abort();
    }
}

/// Sessions this tool started and hasn't seen end, as `<phone> <id>`. One left behind by a crash
/// keeps the phone's camera blocked until someone stops it.
fn notes() -> PathBuf {
    home().join("sharing.txt")
}

fn noted() -> Vec<String> {
    std::fs::read_to_string(notes()).unwrap_or_default().lines().map(str::to_string).collect()
}

fn note(change: impl FnOnce(&mut Vec<String>)) {
    let mut lines = noted();
    change(&mut lines);
    let _ = std::fs::write(notes(), lines.iter().map(|l| format!("{l}\n")).collect::<String>());
}

/// Stops the streams of one session by name, and makes sure they are gone. Never "stop all": that
/// would also end a screen sharing that belongs to Xcode or someone else.
async fn stop_sharing(phone: &mut Phone, id: &str) -> Result<()> {
    let mut trouble = anyhow!("the phone kept sharing its screen");
    for _ in 0..4 {
        // A connection of its own each time: an answer that came late must not be read as the next.
        match timeout(Duration::from_secs(5), stop_once(phone, id)).await {
            Ok(Ok(true)) => {
                let line = format!("{} {id}", phone.udid);
                note(|l| l.retain(|l| *l != line));
                return Ok(());
            }
            Ok(Ok(false)) => sleep(ms(300)).await,
            Ok(Err(e)) => trouble = e,
            Err(_) => trouble = anyhow!("no answer to stopping the screen sharing"),
        }
    }
    Err(trouble)
}

/// Asks once. `true` when the phone no longer lists the session.
async fn stop_once(phone: &mut Phone, id: &str) -> Result<bool> {
    let mut control = phone.service(DISPLAY_SERVICE).await?;
    let status = control.ask("com.apple.coredevice.feature.getmediastreamserverstatus", None, Dictionary::new()).await?;
    let ours = streams(&status, id)?;
    if ours.is_empty() {
        return Ok(true);
    }
    let mut input = Dictionary::new();
    input.insert("stopAll".into(), XPCObject::Bool(false));
    input.insert("identifiers".into(), XPCObject::Array(ours.into_iter().map(XPCObject::UInt64).collect()));
    let action = Some("com.apple.coredevice.action.mediastreamstop");
    control.ask("com.apple.coredevice.feature.stopmediastream", action, input).await?;
    Ok(false)
}

/// The names of the streams that belong to session `id`.
fn streams(status: &Value, id: &str) -> Result<Vec<u64>> {
    let field = |v: &Value, path: &[&str]| -> Option<Value> {
        path.iter().try_fold(v.clone(), |v, k| v.as_dictionary()?.get(k).cloned())
    };
    let sessions = field(status, &["sessions"]).and_then(Value::into_array).ok_or_else(|| anyhow!("the phone didn't list its screen sharing"))?;
    sessions
        .iter()
        .filter(|s| {
            field(s, &["connection", "options", "avcMediaStreamOptionClientSessionID", "uuid"])
                .and_then(Value::into_string)
                .is_some_and(|u| u.eq_ignore_ascii_case(id))
        })
        .map(|s| {
            let name = field(s, &["connection", "streamConfig", "RemoteSSRC"]).and_then(|v| v.as_unsigned_integer());
            name.ok_or_else(|| anyhow!("the phone shares its screen under no name to stop it by"))
        })
        .collect()
}

/// Ends what an earlier run left on this phone.
pub async fn sweep(phone: &mut Phone) -> Result<()> {
    for line in noted() {
        if let Some(id) = line.strip_prefix(&format!("{} ", phone.udid)) {
            stop_sharing(phone, id).await?;
        }
    }
    Ok(())
}

impl Sharing {
    async fn start(phone: &mut Phone, display_id: i64) -> Result<Self> {
        let _ = sweep(phone).await;
        let id = uuid::Uuid::new_v4();
        let line = format!("{} {id}", phone.udid);
        note(|l| l.push(line));
        let started = Self::ask_for(phone, display_id, id).await;
        if started.is_err() {
            // It may have begun all the same.
            let _ = stop_sharing(phone, &id.to_string()).await;
        }
        started
    }

    async fn ask_for(phone: &mut Phone, display_id: i64, id: uuid::Uuid) -> Result<Self> {
        const START: &str = "com.apple.coredevice.feature.startmediastream";
        /// The microphone or the camera is in use.
        const IN_USE: &str = " 9022";
        let (here, there) = (phone.adapter.host_ip().to_string(), phone.adapter.peer_ip().to_string());
        let caller = CallInfoBlob {
            call_id: 0,
            client_version: 1,
            device_type: "Mac17,7".into(),
            framework_version: "2205.3.1".into(),
            os_version: "25F71".into(),
            device_name: None,
            audio_device_uid: None,
        };
        let name = || uuid::Uuid::new_v4().to_string().to_uppercase();
        let mut control = phone.service(DISPLAY_SERVICE).await?;
        let mut socket = phone.adapter.bind_udp(0).await?;
        let offer = build_screen_audio_offer(&name(), &caller).map_err(|e| anyhow!("{e:?}"))?;
        let sound = build_start_audio_parameters(&here, socket.local_port(), &there, 50000, offer, FEATURES, id);
        match control.ask(START, None, sound).await {
            Ok(_) => {}
            // During a call or a screen recording the phone refuses sound but may give the picture.
            Err(e) if e.to_string().ends_with(IN_USE) => {
                socket = phone.adapter.bind_udp(0).await?;
                let ours = uuid::Uuid::new_v4().as_u128() as u32;
                let offer = build_screen_video_offer(&name(), &caller, ours).map_err(|e| anyhow!("{e:?}"))?;
                let port = socket.local_port();
                let picture = build_start_video_parameters(&here, port, &there, 50001, offer, FEATURES, display_id, id);
                if let Err(e) = control.ask(START, None, picture).await {
                    bail!("the phone refused to share its screen, which touching needs: a call, a recording or the camera is in use ({e})");
                }
            }
            Err(e) => return Err(e.context("the phone refused to share its screen, which touching needs")),
        }
        let last_packet = Rc::new(Cell::new(None));
        let seen = last_packet.clone();
        let receiver = tokio::task::spawn_local(async move {
            while socket.recv().await.is_ok() {
                seen.set(Some(Instant::now()));
            }
        });
        let sharing = Self { id, last_packet, receiver };
        for _ in 0..100 {
            if sharing.alive() {
                return Ok(sharing);
            }
            sleep(ms(25)).await;
        }
        bail!("the phone agreed to share its screen but sent nothing")
    }

    fn alive(&self) -> bool {
        self.last_packet.get().is_some_and(|t| t.elapsed() < ms(2500))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Home,
    Lock,
    VolumeUp,
    VolumeDown,
}

impl Button {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "home" => Self::Home,
            "lock" => Self::Lock,
            "volume-up" => Self::VolumeUp,
            "volume-down" => Self::VolumeDown,
            _ => bail!("no button {name:?}: home, lock, volume-up, volume-down"),
        })
    }
}

pub struct Hands {
    sharing: Sharing,
    touch: UniversalHidServiceClient<Box<dyn ReadWrite>>,
    surface: u64,
    lifted: Instant,
}

impl Hands {
    pub async fn open(phone: &mut Phone, display: &Display) -> Result<Self> {
        let sharing = Sharing::start(phone, display.display_id).await?;
        match Self::connect(phone).await {
            Ok((touch, surface)) => Ok(Self { sharing, touch, surface, lifted: Instant::now() }),
            Err(e) => {
                let _ = stop_sharing(phone, &sharing.id.to_string()).await;
                Err(e)
            }
        }
    }

    async fn connect(phone: &mut Phone) -> Result<(UniversalHidServiceClient<Box<dyn ReadWrite>>, u64)> {
        let mut touch: UniversalHidServiceClient<_> = phone.client().await?;
        let surfaces = ask("touch surfaces", touch.list_connected_services()).await?;
        let surface = surfaces
            .iter()
            .find(|s| s.product.as_deref().is_some_and(|p| p.starts_with("CoreDevice touchscreen(")))
            .map_or(DIGITIZER_SURFACE_MAIN_TOUCHSCREEN, |s| s.service_id);
        // The phone needs a moment to open the new touch surface, and can lose its first report:
        // give it one that lifts a finger that isn't there.
        for pause in [300, 60] {
            let nothing = build_touchscreen_report(TOUCHSCREEN_STATE_RELEASE, u16::MAX, u16::MAX, None);
            ask("touch", touch.send_report(surface, nothing)).await?;
            sleep(ms(pause)).await;
        }
        Ok((touch, surface))
    }

    pub fn alive(&self) -> bool {
        self.sharing.alive()
    }

    /// Lets go of everything. Ending the input connection also lifts a finger and takes away a
    /// keyboard that an error left there.
    pub async fn close(self, phone: &mut Phone) -> Result<()> {
        // Let the phone read the last report.
        sleep(ms(300)).await;
        drop(self.touch);
        stop_sharing(phone, &self.sharing.id.to_string()).await
    }

    async fn report(&mut self, state: u8, at: (u16, u16)) -> Result<()> {
        ask("touch", self.touch.send_report(self.surface, build_touchscreen_report(state, at.0, at.1, None))).await
    }

    /// A finger along `path` (time since the start, panel point), then lifted. It is lifted even
    /// when a report failed on the way.
    async fn finger(&mut self, path: &[(Duration, (u16, u16))], rest: Duration) -> Result<()> {
        let Some((_, end)) = path.last().copied() else { return Ok(()) };
        let began = Instant::now();
        let mut moved = Ok(());
        for (at, point) in path {
            sleep(at.saturating_sub(began.elapsed())).await;
            moved = self.report(TOUCHSCREEN_STATE_CONTACT, *point).await;
            if moved.is_err() {
                break;
            }
        }
        sleep(rest).await;
        let lifted = self.report(TOUCHSCREEN_STATE_RELEASE, end).await;
        self.lifted = Instant::now();
        moved.and(lifted)
    }

    pub async fn tap(&mut self, display: &Display, at: (f64, f64), hold: Duration, times: u32) -> Result<()> {
        // Two separate taps too close together would count as a double tap.
        sleep(ms(150).saturating_sub(self.lifted.elapsed())).await;
        for i in 0..times {
            if i > 0 {
                sleep(ms(80)).await;
            }
            self.finger(&[(ms(0), display.to_panel(at))], hold).await?;
        }
        Ok(())
    }

    /// Moves a finger from one point to another. It slows down and rests before lifting, so that
    /// a list stays where it was put.
    pub async fn swipe(&mut self, display: &Display, from: (f64, f64), to: (f64, f64), time: Duration) -> Result<()> {
        sleep(ms(150).saturating_sub(self.lifted.elapsed())).await;
        self.finger(&swipe_path(display, from, to, time), ms(16)).await
    }

    pub async fn press(&mut self, phone: &mut Phone, button: Button) -> Result<()> {
        let (usage, hold) = match button {
            Button::Home => (0x40, 80),
            Button::Lock => (0x30, 200),
            Button::VolumeUp => (0xe9, 80),
            Button::VolumeDown => (0xea, 80),
        };
        let mut buttons: IndigoHidClient<_> = phone.client().await?;
        let down = ask("button", buttons.send_button(0x0c, usage, ButtonState::Down)).await;
        sleep(ms(hold)).await;
        // Let go even when pressing seemed to fail: it may have arrived.
        let up = ask("button", buttons.send_button(0x0c, usage, ButtonState::Up)).await;
        down.and(up)?;
        sleep(ms(800)).await;
        Ok(())
    }

    /// Presses keys on a hardware keyboard that is attached only meanwhile: while there is one,
    /// the phone hides its own keyboard. `stop` is looked at before every key.
    pub async fn keys(&mut self, strokes: &[Stroke], stop: &Cell<bool>) -> Result<()> {
        let hid = &mut self.touch;
        let usage = |k: u16| KeyboardUsage::new(k).map_err(|e| anyhow!("key: {e}"));
        let mut board = ask("keyboard", hid.create_main_keyboard()).await?;
        let typed: Result<()> = async {
            // Keys sent sooner than this after attaching are lost.
            sleep(ms(350)).await;
            ask("keyboard", hid.set_main_keyboard_usages(&mut board, [])).await?;
            sleep(ms(400)).await;
            let mut changed = Instant::now();
            for s in strokes {
                sleep(s.after_change.saturating_sub(changed.elapsed())).await;
                if stop.get() {
                    bail!("stopped while typing");
                }
                let with: Vec<KeyboardUsage> = s.with.map(usage).transpose()?.into_iter().collect();
                let all: Vec<KeyboardUsage> = with.iter().copied().chain([usage(s.key)?]).collect();
                let steps = if with.is_empty() { vec![all, vec![]] } else { vec![with.clone(), all, with, vec![]] };
                for step in steps {
                    ask("keyboard", hid.set_main_keyboard_usages(&mut board, step)).await?;
                    sleep(ms(20)).await;
                }
                if s.changes {
                    changed = Instant::now();
                    sleep(ms(150)).await;
                }
            }
            sleep(ms(250)).await;
            Ok(())
        }
        .await;
        let removed = ask("keyboard", hid.remove_main_keyboard(&mut board)).await;
        typed?;
        removed
    }
}

fn swipe_path(display: &Display, from: (f64, f64), to: (f64, f64), time: Duration) -> Vec<(Duration, (u16, u16))> {
    let steps = (time.as_millis() / 16).clamp(6, 300) as u32;
    let mut path: Vec<_> = (0..=steps)
        .map(|i| {
            let t = f64::from(i) / f64::from(steps);
            let eased = 1.0 - (1.0 - t).powi(2);
            let at = (from.0 + (to.0 - from.0) * eased, from.1 + (to.1 - from.1) * eased);
            (time.mul_f64(t), display.to_panel(at))
        })
        .collect();
    // The phone only counts reports that differ: rest within about a pixel.
    let end = path[path.len() - 1].1;
    for i in 1..=4u32 {
        let wobble = if i % 2 == 1 { end.0.checked_add(51).unwrap_or_else(|| end.0 - 51) } else { end.0 };
        path.push((time + ms(16) * i, (wobble, end.1)));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swipe_starts_and_rests_where_it_should() {
        let d = Display::parse(&crate::display::tests::info(vec![])).unwrap();
        let p = swipe_path(&d, (200.0, 700.0), (200.0, 300.0), ms(400));
        assert_eq!(p[0], (ms(0), d.to_panel((200.0, 700.0))));
        assert_eq!(p.last().unwrap().1, d.to_panel((200.0, 300.0)));
        assert!(p.windows(2).all(|w| w[0].0 < w[1].0), "time goes forward");
        assert!(p[p.len() - 5..].windows(2).all(|w| w[0].1 != w[1].1), "resting reports differ");
        // At the panel's right edge the wobble must stay on the panel.
        swipe_path(&d, (0.0, 700.0), (402.0, 700.0), ms(400));
        swipe_path(&d, (402.0, 700.0), (0.0, 700.0), ms(400));
    }

    #[test]
    fn finds_only_its_own_streams() {
        let dict = |pairs: Vec<(&str, Value)>| Value::Dictionary(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let session = |id: &str, name: Option<u64>| {
            let config = dict(name.map(|n| ("RemoteSSRC", Value::Integer(n.into()))).into_iter().collect());
            let options = dict(vec![("avcMediaStreamOptionClientSessionID", dict(vec![("uuid", id.into())]))]);
            dict(vec![("connection", dict(vec![("options", options), ("streamConfig", config)]))])
        };
        let status = |s: Vec<Value>| dict(vec![("sessions", Value::Array(s))]);
        assert_eq!(streams(&status(vec![session("AB", Some(7)), session("cd", Some(8))]), "ab").unwrap(), [7]);
        assert!(streams(&status(vec![session("cd", None)]), "ab").unwrap().is_empty());
        assert!(streams(&status(vec![session("ab", None)]), "ab").is_err(), "can't be stopped by name");
        assert!(streams(&dict(vec![]), "ab").is_err(), "no list is not an empty list");
        assert!(Button::parse("power-off").is_err());
    }
}
