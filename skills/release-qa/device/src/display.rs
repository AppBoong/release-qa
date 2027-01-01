//! Screen size, rotation, and where a point on the screen is on the touch panel.

use anyhow::{Result, anyhow, bail};
use plist::{Dictionary, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    /// Screen size in points, as the person holding the phone sees it.
    pub width: f64,
    pub height: f64,
    /// Clockwise quarter turns from the panel's own orientation.
    quarters: u8,
    pub display_id: i64,
    /// The phone's backlight is on. `true` when the phone doesn't say.
    pub lit: bool,
}

impl Display {
    /// The display from CoreDevice's display information. Only phones with one built-in panel:
    /// tablets and foldables turn their touch panel separately from the picture.
    pub fn parse(info: &Value) -> Result<Self> {
        let number = |v: &Value| v.as_real().or_else(|| v.as_signed_integer().map(|i| i as f64));
        let size = |d: &Dictionary| -> Option<(f64, f64)> {
            let corner = d.get("bounds")?.as_array()?.get(1)?.as_array()?;
            let (w, h) = (number(corner.first()?)?, number(corner.get(1)?)?);
            (w > 0.0 && h > 0.0).then_some((w, h))
        };
        let text = |d: &Dictionary, k: &str| d.get(k).and_then(Value::as_string).map(str::to_string);
        let panels: Vec<&Dictionary> = info
            .as_dictionary()
            .and_then(|d| d.get("displays"))
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("the phone listed no displays"))?
            .iter()
            .filter_map(Value::as_dictionary)
            .collect();
        // Only a foldable says which of its panels is in use.
        if panels.iter().any(|d| d.contains_key("active")) {
            bail!("foldables are not supported: use a simulator");
        }
        let panels: Vec<&Dictionary> = panels
            .into_iter()
            .filter(|d| size(d).is_some())
            .filter(|d| d.get("primary").and_then(Value::as_boolean) != Some(false))
            .collect();
        let [panel] = panels[..] else {
            bail!("expected one built-in screen, found {}", panels.len());
        };
        if text(panel, "nativeOrientation").is_some_and(|o| o != "rot0") {
            bail!("this device's touch panel is turned from its screen (an iPad): not supported, use a simulator");
        }
        let quarters = match text(panel, "currentOrientation").as_deref() {
            None | Some("rot0") => 0,
            Some("rot90") => 1,
            Some("rot180") => 2,
            Some("rot270") => 3,
            Some(o) => bail!("unknown screen orientation {o}"),
        };
        let scale = panel.get("pointScale").and_then(number).filter(|s| *s > 0.0).unwrap_or(3.0);
        let (w, h) = size(panel).expect("checked above");
        let (w, h) = (w / scale, h / scale);
        let (width, height) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
        Ok(Self {
            width,
            height,
            quarters,
            display_id: panel.get("displayId").and_then(Value::as_signed_integer).unwrap_or(1),
            lit: text(panel, "backlightState").is_none_or(|b| b != "off"),
        })
    }

    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= 0.0 && y >= 0.0 && x <= self.width && y <= self.height
    }

    /// Whether points read from `other` still mean the same places.
    pub fn same_place(&self, other: &Display) -> bool {
        Self { lit: true, ..self.clone() } == Self { lit: true, ..other.clone() }
    }

    /// The touch panel's 0..=65535 coordinates of a screen point.
    pub fn to_panel(&self, (x, y): (f64, f64)) -> (u16, u16) {
        let (u, v) = (x / self.width, y / self.height);
        let (u, v) = match self.quarters {
            0 => (u, v),
            1 => (v, 1.0 - u),
            2 => (1.0 - u, 1.0 - v),
            _ => (1.0 - v, u),
        };
        // The phone ignores reports outside the range without saying so.
        let scale = |s: f64| (s * 65535.0).round().clamp(0.0, 65535.0) as u16;
        (scale(u), scale(v))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn info(extra: Vec<(&str, Value)>) -> Value {
        let n = |v: i64| Value::Integer(v.into());
        let mut panel = Dictionary::new();
        panel.insert("bounds".into(), Value::Array(vec![
            Value::Array(vec![n(0), n(0)]),
            Value::Array(vec![n(1206), n(2622)]),
        ]));
        panel.insert("pointScale".into(), n(3));
        panel.insert("primary".into(), true.into());
        panel.insert("currentOrientation".into(), "rot0".into());
        for (k, v) in extra {
            panel.insert(k.into(), v);
        }
        let mut wireless = Dictionary::new();
        wireless.insert("primary".into(), false.into());
        let mut d = Dictionary::new();
        d.insert("displays".into(), Value::Array(vec![panel.into(), wireless.into()]));
        d.into()
    }

    #[test]
    fn upright_phone() {
        let d = Display::parse(&info(vec![])).unwrap();
        assert_eq!((d.width, d.height, d.lit), (402.0, 874.0, true));
        assert_eq!(d.to_panel((0.0, 0.0)), (0, 0));
        assert_eq!(d.to_panel((402.0, 874.0)), (65535, 65535));
        assert_eq!(d.to_panel((-9.0, 9999.0)), (0, 65535));
    }

    #[test]
    fn sideways_phone_swaps_size_and_turns_points() {
        let d = Display::parse(&info(vec![("currentOrientation", "rot90".into())])).unwrap();
        assert_eq!((d.width, d.height), (874.0, 402.0));
        assert_eq!(d.to_panel((0.0, 0.0)), (0, 65535));
        let d = Display::parse(&info(vec![("currentOrientation", "rot270".into())])).unwrap();
        assert_eq!(d.to_panel((0.0, 0.0)), (65535, 0));
    }

    #[test]
    fn dark_screen_and_ipad() {
        assert!(!Display::parse(&info(vec![("backlightState", "off".into())])).unwrap().lit);
        assert!(Display::parse(&info(vec![("nativeOrientation", "rot270".into())])).is_err());
        assert!(Display::parse(&info(vec![("active", true.into())])).is_err(), "a foldable");
    }
}
