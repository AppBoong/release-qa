//! One reading of the screen, as a numbered list of elements.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, anyhow};

use crate::{
    archive::{self, Node},
    display::Display,
};

/// The numbers the accessibility service uses for what it tells about an element.
mod attribute {
    pub const LABEL: i64 = 3;
    pub const CHILDREN: i64 = 8;
    pub const VISIBLE_CHILDREN: i64 = 9;
    pub const FRAME: i64 = 21;
    pub const IDENTIFIER: i64 = 25;
    pub const PLAIN_LABEL: i64 = 33;
    pub const ROLE: i64 = 45;
    pub const VALUE: i64 = 53;
    pub const TRAITS: i64 = 77;
}

/// `UIAccessibilityTraits` bits. Those from 18 up are not public names.
mod bit {
    pub const BUTTON: u64 = 1;
    pub const LINK: u64 = 1 << 1;
    pub const IMAGE: u64 = 1 << 2;
    pub const SELECTED: u64 = 1 << 3;
    pub const KEY: u64 = 1 << 5;
    pub const TEXT: u64 = 1 << 6;
    pub const DISABLED: u64 = 1 << 8;
    pub const SEARCH: u64 = 1 << 10;
    pub const ADJUSTABLE: u64 = 1 << 12;
    pub const HEADER: u64 = 1 << 16;
    pub const FIELD: u64 = 1 << 18;
    pub const EDITING: u64 = 1 << 21;
    pub const SECURE: u64 = 1 << 24;
    pub const BACK: u64 = 1 << 27;
    pub const TAB: u64 = 1 << 28;
    pub const TOGGLE: u64 = 1 << 53;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub pid: i64,
    id: u64,
}

impl Key {
    fn of(n: &Node) -> Option<Self> {
        (n.class() == "AXPTranslationObject")
            .then(|| Some(Self { pid: n.get("pid")?.int()?, id: n.get("objectID")?.bits()? }))
            .flatten()
    }
}

/// One answer of the accessibility service: what it told about each element.
#[derive(Debug, Clone, Default)]
pub struct Dump {
    /// The second answer, which adds the developers' identifiers.
    pub additional: bool,
    pub applications: Vec<Key>,
    facts: HashMap<Key, HashMap<i64, Node>>,
}

impl Dump {
    /// `None` when the message is a notice and not a reading.
    pub fn parse(bytes: &[u8]) -> Result<Option<Self>> {
        let root = archive::decode_layers(bytes)?;
        let result = root.get("resultData").ok_or_else(|| anyhow!("unknown accessibility message"))?;
        let Some(entries) = result.get("treeDump") else { return Ok(None) };
        let kind = result.get("treeDumpType").and_then(Node::text).unwrap_or_default();
        let mut dump = Self { additional: kind.ends_with("AdditionalData"), ..Self::default() };
        for entry in entries.list() {
            let data = entry.get("resultData").unwrap_or(&Node::Null);
            let subject = entry.get("associatedTranslationObject").and_then(Key::of);
            let number = entry.get("attribute").and_then(Node::int).unwrap_or(0);
            match (entry.get("associatedRequestType").and_then(Node::int), subject, data) {
                // Which application is on screen.
                (Some(4), _, app) => {
                    if let Some(key) = Key::of(app) {
                        dump.facts.entry(key).or_default();
                        if !dump.applications.contains(&key) {
                            dump.applications.push(key);
                        }
                    }
                }
                // Several facts about one element.
                (Some(5), Some(key), Node::Map(pairs)) => {
                    let facts = dump.facts.entry(key).or_default();
                    for (k, v) in pairs {
                        if let Some(n) = k.int() {
                            facts.insert(n, v.clone());
                        }
                    }
                }
                // One fact. It can come in another form than in a batch, so a batch wins.
                (Some(3), Some(key), value) => {
                    dump.facts.entry(key).or_default().entry(number).or_insert_with(|| value.clone());
                }
                _ => {}
            }
        }
        Ok(Some(dump))
    }

    pub fn is_empty(&self) -> bool {
        self.applications.is_empty()
    }

    /// Adds what the second answer knows about the same elements.
    pub fn add(&mut self, more: &Dump) {
        for (key, facts) in &more.facts {
            if let Some(mine) = self.facts.get_mut(key) {
                for (n, v) in facts {
                    mine.entry(*n).or_insert_with(|| v.clone());
                }
            }
        }
    }

    pub fn describes_same(&self, other: &Dump) -> bool {
        self.facts.len() == other.facts.len() && self.facts.keys().all(|k| other.facts.contains_key(k))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    fn parse(s: &str) -> Option<Self> {
        let n: Vec<f64> = s
            .split(|c: char| "{}, ".contains(c))
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().ok().filter(|v: &f64| v.is_finite()))
            .collect::<Option<_>>()?;
        let [x, y, w, h] = n[..] else { return None };
        Some(Self { x, y, w, h })
    }

    fn holds(&self, (x, y): (f64, f64), margin: f64) -> bool {
        x > self.x - margin && x < self.x + self.w + margin && y > self.y - margin && y < self.y + self.h + margin
    }

    fn middle(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn clip(&self, d: &Display) -> Option<Self> {
        let (x, y) = (self.x.max(0.0), self.y.max(0.0));
        let (r, b) = ((self.x + self.w).min(d.width), (self.y + self.h).min(d.height));
        (r - x >= 1.0 && b - y >= 1.0).then_some(Self { x, y, w: r - x, h: b - y })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub role: &'static str,
    pub label: String,
    pub value: String,
    pub identifier: String,
    pub frame: Option<Frame>,
    pub enabled: bool,
    pub selected: bool,
    pub editing: bool,
    pub pid: i64,
}

impl Element {
    fn line(&self, number: usize) -> String {
        let mut s = format!("e{number} {}", self.role);
        for (name, text) in [("", &self.label), ("value=", &self.value), ("id=", &self.identifier)] {
            if !text.is_empty() {
                s += &format!(" {name}{text:?}");
            }
        }
        match self.frame {
            Some(f) => s += &format!(" ({:.0},{:.0} {:.0}x{:.0})", f.x, f.y, f.w, f.h),
            None => s += " (position unknown)",
        }
        for (on, word) in [(!self.enabled, "disabled"), (self.selected, "selected"), (self.editing, "editing")] {
            if on {
                s += &format!(" {word}");
            }
        }
        s
    }
}

#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub width: f64,
    pub height: f64,
    pub applications: Vec<i64>,
    pub elements: Vec<Element>,
}

fn role(bits: u64, number: Option<i64>, has_text: bool) -> &'static str {
    let has = |b| bits & b != 0;
    match () {
        _ if has(bit::SECURE) => "secure-field",
        _ if has(bit::SEARCH) => "search-field",
        _ if has(bit::FIELD) => "text-field",
        _ if has(bit::TOGGLE) || number == Some(3) => "switch",
        _ if has(bit::KEY) => "key",
        _ if has(bit::TAB) => "tab",
        _ if has(bit::ADJUSTABLE) => "slider",
        _ if has(bit::LINK) => "link",
        _ if has(bit::BACK) => "back-button",
        _ if has(bit::BUTTON) || number == Some(2) => "button",
        _ if has(bit::HEADER) => "header",
        _ if has(bit::IMAGE) => "image",
        _ if has(bit::TEXT) || has_text => "text",
        _ => "group",
    }
}

/// Without characters that only steer layout; they would keep a label from matching.
fn tidy(s: &str) -> String {
    let invisible = |c: char| matches!(c, '\u{fffc}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    s.chars().filter(|c| !invisible(*c)).map(|c| if c == '\u{a0}' { ' ' } else { c }).collect::<String>().trim().to_string()
}

impl Screen {
    pub fn build(dump: &Dump, display: &Display) -> Self {
        let mut screen = Self {
            width: display.width,
            height: display.height,
            applications: dump.applications.iter().map(|k| k.pid).collect(),
            elements: Vec::new(),
        };
        let mut seen: HashSet<Key> = dump.applications.iter().copied().collect();
        for app in &dump.applications {
            // Depth first, so the list reads in the app's own order.
            let mut todo = dump.children(app);
            todo.reverse();
            while let Some(key) = todo.pop() {
                if !seen.insert(key) {
                    continue;
                }
                let mut children = dump.children(&key);
                children.reverse();
                todo.extend(children);
                screen.elements.extend(dump.element(&key, display));
            }
        }
        screen
    }

    /// As text. Of what a `guest` process shows in the app only the number is told.
    pub fn print(&self, owner: impl Fn(i64) -> String, guest: impl Fn(i64) -> bool) -> String {
        let apps: Vec<String> = self.applications.iter().map(|p| owner(*p)).collect();
        let mut out = format!("screen {:.0}x{:.0} front: {}\n", self.width, self.height, apps.join(", "));
        let mut guests: Vec<(i64, usize)> = Vec::new();
        for (i, e) in self.elements.iter().enumerate() {
            if guest(e.pid) {
                match guests.iter_mut().find(|(p, _)| *p == e.pid) {
                    Some((_, n)) => *n += 1,
                    None => guests.push((e.pid, 1)),
                }
                continue;
            }
            out += &e.line(i + 1);
            out.push('\n');
        }
        for (pid, n) in guests {
            out += &format!("({n} more things belong to {}: take a screenshot, and touch them by x,y with --system)\n", owner(pid));
        }
        if self.elements.is_empty() {
            out += "(no elements; take a screenshot to see what is on screen)\n";
        }
        out
    }

    /// An element by its number in the last reading, or by its exact label or identifier.
    pub fn find(&self, target: &str) -> Result<&Element> {
        if let Some(n) = target.strip_prefix('e').and_then(|n| n.parse::<usize>().ok()) {
            return n.checked_sub(1).and_then(|i| self.elements.get(i)).ok_or_else(|| anyhow!("no {target} in the last reading"));
        }
        let hits: Vec<(usize, &Element)> = self
            .elements
            .iter()
            .enumerate()
            .filter(|(_, e)| e.label == target || e.identifier == target)
            .collect();
        // An empty field has no label; the hint in it reads as its value.
        let hits = if hits.is_empty() {
            self.elements.iter().enumerate().filter(|(_, e)| e.role.ends_with("field") && e.value == target).collect()
        } else {
            hits
        };
        match hits[..] {
            [(_, e)] => Ok(e),
            [] => Err(anyhow!("nothing on screen is labelled {target:?}")),
            _ => {
                let names: Vec<String> = hits.iter().map(|(i, _)| format!("e{}", i + 1)).collect();
                Err(anyhow!("{target:?} matches {}: use one of these numbers", names.join(", ")))
            }
        }
    }

    pub fn shows(&self, text: &str) -> bool {
        self.elements.iter().any(|e| e.label.contains(text) || e.value.contains(text) || e.identifier == text)
    }

    /// Whether an element like `e` is still where `e` was.
    pub fn still_has(&self, e: &Element) -> bool {
        let near = |a: Option<Frame>, b: Option<Frame>| match (a, b) {
            (Some(a), Some(b)) => [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h].iter().all(|d| d.abs() <= 2.0),
            (a, b) => a.is_none() && b.is_none(),
        };
        self.elements.iter().any(|o| o.pid == e.pid && o.role == e.role && o.label == e.label && near(o.frame, e.frame))
    }

    /// Same elements in the same places, to the point.
    pub fn same_as(&self, other: &Screen) -> bool {
        let brief = |s: &Screen| -> Vec<(String, String, [i64; 4])> {
            let place = |f: Option<Frame>| f.map_or([0; 4], |f| [f.x, f.y, f.w, f.h].map(|v| v.round() as i64));
            s.elements.iter().map(|e| (e.label.clone(), e.value.clone(), place(e.frame))).collect()
        };
        self.applications == other.applications && brief(self) == brief(other)
    }

    /// Where to put a finger to press `e`. Not always the middle: a settings row's switch sits at
    /// its end, and a full-screen "close" button lies behind the things in front of it.
    pub fn touch_point(&self, e: &Element) -> Result<(f64, f64)> {
        let f = e.frame.ok_or_else(|| anyhow!("its position is unknown: use coordinates from a screenshot"))?;
        if e.role == "switch" && f.w > 3.0 * f.h {
            return Ok((f.x + f.w - 26.0, f.y + f.h / 2.0));
        }
        let over: Vec<Frame> = self
            .elements
            .iter()
            .filter(|o| !std::ptr::eq(*o, e))
            .filter_map(|o| o.frame)
            .filter(|o| o.w * o.h < f.w * f.h * 0.9)
            .collect();
        for margin in [16.0, 4.0, 0.0] {
            let free = |p: (f64, f64)| over.iter().all(|o| !o.holds(p, margin));
            if free(f.middle()) {
                return Ok(f.middle());
            }
            // A full-screen element only: a row's own text and icons are part of the row.
            if f.w * f.h > 0.5 * self.width * self.height {
                let grid = (1..20).flat_map(|r| (1..10).map(move |c| (c, r)));
                let spot = grid
                    .map(|(c, r)| (f.x + f.w * f64::from(c) / 10.0, f.y + f.h * f64::from(r) / 20.0))
                    .filter(|p| free(*p))
                    .min_by(|a, b| {
                        let far = |p: &(f64, f64)| (p.0 - f.middle().0).hypot(p.1 - f.middle().1);
                        far(a).total_cmp(&far(b))
                    });
                if let Some(p) = spot {
                    return Ok(p);
                }
            }
        }
        Ok(f.middle())
    }
}

impl Dump {
    fn children(&self, key: &Key) -> Vec<Key> {
        let Some(facts) = self.facts.get(key) else { return Vec::new() };
        let of = |n| facts.get(&n).map(|v| v.list().iter().filter_map(Key::of).collect::<Vec<_>>()).unwrap_or_default();
        let visible = of(attribute::VISIBLE_CHILDREN);
        if visible.is_empty() { of(attribute::CHILDREN) } else { visible }
    }

    fn element(&self, key: &Key, display: &Display) -> Option<Element> {
        let facts = self.facts.get(key)?;
        let text = |n: i64| facts.get(&n).and_then(Node::text).map(|t| tidy(&t)).unwrap_or_default();
        let label = Some(text(attribute::LABEL)).filter(|l| !l.is_empty()).unwrap_or_else(|| text(attribute::PLAIN_LABEL));
        let (mut value, identifier) = (text(attribute::VALUE), text(attribute::IDENTIFIER));
        let bits = facts.get(&attribute::TRAITS).and_then(Node::bits).unwrap_or(0);
        let role = role(bits, facts.get(&attribute::ROLE).and_then(Node::int), !label.is_empty() || !value.is_empty());
        // The phone answers 0 for most things that have no value.
        if matches!(facts.get(&attribute::VALUE), Some(Node::Int(0))) && !matches!(role, "switch" | "slider" | "tab") {
            value.clear();
        }
        let raw = facts.get(&attribute::FRAME).and_then(|v| v.get("NS.rectval")).and_then(Node::text).and_then(|t| Frame::parse(&t));
        let frame = raw.and_then(|f| f.clip(display));
        // Scrolled out of view, or a container that says nothing.
        if raw.is_some() && frame.is_none() || role == "group" && identifier.is_empty() {
            return None;
        }
        Some(Element {
            role,
            // What a password field holds stays on the phone.
            value: if role == "secure-field" && !value.is_empty() { "(hidden)".into() } else { value },
            label,
            identifier,
            frame,
            enabled: bits & bit::DISABLED == 0,
            selected: bits & bit::SELECTED != 0,
            editing: bits & bit::EDITING != 0,
            pid: key.pid,
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{archive::tests::encode, display};

    fn obj(class: &str, fields: Vec<(&str, Node)>) -> Node {
        Node::Object { class: class.into(), fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect() }
    }
    fn key(id: i64) -> Node {
        obj("AXPTranslationObject", vec![("pid", Node::Int(50)), ("objectID", Node::Int(id))])
    }
    fn t(s: &str) -> Node {
        Node::Text(s.into())
    }
    fn rect(s: &str) -> Node {
        obj("NSValue", vec![("NS.rectval", t(s)), ("NS.special", Node::Int(3))])
    }
    fn about(id: i64, facts: Vec<(i64, Node)>) -> Node {
        let map = facts.into_iter().map(|(k, v)| (Node::Int(k), v)).collect();
        obj("R", vec![
            ("associatedRequestType", Node::Int(5)),
            ("associatedTranslationObject", key(id)),
            ("resultData", Node::Map(map)),
        ])
    }
    fn message(kind: &str, entries: Vec<Node>) -> Vec<u8> {
        let inner = encode(&obj("Resp", vec![(
            "resultData",
            Node::Map(vec![(t("treeDumpType"), t(kind)), (t("treeDump"), Node::List(entries))]),
        )]));
        encode(&Node::Bytes(inner))
    }
    fn reading() -> Dump {
        let app = obj("R", vec![("associatedRequestType", Node::Int(4)), ("resultData", key(1))]);
        Dump::parse(&message("AXPTreeDumpTypeInitialDump", vec![
            app,
            about(1, vec![(8, Node::List(vec![key(2), key(3), key(4), key(5), key(6)]))]),
            about(2, vec![(3, t("저장\u{200b}")), (53, Node::Int(0)), (21, rect("{{20, 100}, {360, 44}}")), (77, Node::Int(1))]),
            about(3, vec![(3, t("알림")), (53, t("0")), (21, rect("{{20, 200}, {360, 30}}")), (77, Node::Int(1 << 53))]),
            about(4, vec![(53, t("secret")), (21, rect("{{20, 300}, {360, 30}}")), (77, Node::Int(1 << 24))]),
            about(5, vec![(3, t("아래")), (21, rect("{{20, 3000}, {360, 30}}")), (77, Node::Int(64))]),
            about(6, vec![(3, t("닫기")), (21, rect("{{0, 0}, {402, 874}}")), (77, Node::Int(1))]),
        ]))
        .unwrap()
        .unwrap()
    }
    fn screen() -> Screen {
        Screen::build(&reading(), &Display::parse(&display::tests::info(vec![])).unwrap())
    }

    #[test]
    fn lists_what_is_on_screen_and_hides_secrets() {
        let out = screen().print(|p| format!("app{p}"), |_| false);
        assert!(out.starts_with("screen 402x874 front: app50\n"), "{out}");
        assert!(out.contains("e1 button \"저장\" (20,100 360x44)"), "{out}");
        assert!(out.contains("e3 secure-field value=\"(hidden)\""), "{out}");
        assert!(!out.contains("secret") && !out.contains("아래"), "{out}");
        let out = screen().print(|p| format!("app{p}"), |p| p == 50);
        assert!(out.contains("(4 more things belong to app50") && !out.contains("저장"), "{out}");
    }

    #[test]
    fn notices_that_something_moved() {
        let (a, mut b) = (screen(), screen());
        assert!(a.same_as(&b) && b.still_has(&a.elements[0]));
        b.elements[0].frame.as_mut().unwrap().y += 90.0;
        assert!(!a.same_as(&b) && !b.still_has(&a.elements[0]) && b.still_has(&a.elements[1]));
    }

    #[test]
    fn finds_by_number_or_label_and_refuses_guesses() {
        let s = screen();
        assert_eq!(s.find("저장").unwrap().role, "button");
        assert_eq!(s.find("e2").unwrap().label, "알림");
        assert!(s.find("e99").is_err() && s.find("e0").is_err() && s.find("없음").is_err());
    }

    #[test]
    fn touches_the_switch_and_keeps_off_things_in_front() {
        let s = screen();
        assert_eq!(s.touch_point(s.find("알림").unwrap()).unwrap(), (354.0, 215.0));
        let (x, y) = s.touch_point(s.find("닫기").unwrap()).unwrap();
        let covered = s.elements.iter().filter(|e| e.label != "닫기").filter_map(|e| e.frame).any(|f| f.holds((x, y), 0.0));
        assert!(!covered, "({x},{y})");
    }

    #[test]
    fn the_second_answer_adds_identifiers() {
        let mut first = reading();
        let more = Dump::parse(&message("AXPTreeDumpTypeAdditionalData", vec![about(2, vec![(25, t("save"))])])).unwrap().unwrap();
        assert!(more.additional && !first.describes_same(&more));
        first.add(&more);
        let s = Screen::build(&first, &Display::parse(&display::tests::info(vec![])).unwrap());
        assert_eq!(s.find("save").unwrap().label, "저장");
    }
}
