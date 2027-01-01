//! Command-line arguments, for both the shell and the session.

use anyhow::{Result, anyhow, bail};

pub struct Args(Vec<String>);

impl Args {
    pub fn new(args: Vec<String>) -> Self {
        Self(args)
    }

    /// Everything after `--` is text, whatever it looks like.
    fn options(&self) -> usize {
        self.0.iter().position(|a| a == "--").unwrap_or(self.0.len())
    }

    pub fn flag(&mut self, name: &str) -> bool {
        let end = self.options();
        let found = self.0[..end].iter().position(|a| a == name);
        found.map(|i| self.0.remove(i)).is_some()
    }

    pub fn value(&mut self, name: &str) -> Result<Option<String>> {
        let end = self.options();
        let Some(i) = self.0[..end].iter().position(|a| a == name) else { return Ok(None) };
        if i + 1 >= end {
            bail!("{name} needs a value");
        }
        self.0.remove(i);
        Ok(Some(self.0.remove(i)))
    }

    pub fn number(&mut self, name: &str) -> Result<Option<u64>> {
        self.value(name)?.map(|v| v.parse().map_err(|_| anyhow!("{name} needs a whole number, not {v:?}"))).transpose()
    }

    pub fn optional(&mut self) -> Option<String> {
        let text = self.0.first().is_some_and(|a| a == "--");
        if text {
            self.0.remove(0);
        }
        let next = self.0.first().filter(|a| text || !a.starts_with("--"))?.clone();
        self.0.remove(0);
        if text {
            // What follows is still text.
            self.0.insert(0, "--".into());
        }
        Some(next)
    }

    pub fn take(&mut self, what: &str) -> Result<String> {
        self.optional().ok_or_else(|| anyhow!("missing: {what}"))
    }

    pub fn end(&self) -> Result<()> {
        match self.0.iter().find(|a| *a != "--") {
            Some(a) => bail!("didn't understand {a:?}"),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Args {
        Args::new(s.split(' ').map(str::to_string).collect())
    }

    #[test]
    fn options_anywhere_and_text_after_dashes() {
        let mut a = args("tap --hold 800 e3 --system");
        assert_eq!(a.take("").unwrap(), "tap");
        assert_eq!(a.number("--hold").unwrap(), Some(800));
        assert!(a.flag("--system") && !a.flag("--twice"));
        assert_eq!(a.take("").unwrap(), "e3");
        a.end().unwrap();
        let mut a = args("type -- --system");
        assert!(!a.flag("--system"));
        assert_eq!((a.take("").unwrap(), a.take("").unwrap()), ("type".into(), "--system".into()));
        a.end().unwrap();
    }

    #[test]
    fn mistakes_are_named() {
        assert!(args("--hold").value("--hold").is_err());
        assert!(args("--hold x").number("--hold").is_err());
        assert!(args("--hodl").take("target").is_err() && args("extra").end().is_err());
    }
}
