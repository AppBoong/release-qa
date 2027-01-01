//! Reads the keyed archives the accessibility service answers with.

use std::cell::{Cell, RefCell};

use anyhow::{Result, anyhow, bail};
use plist::{Dictionary, Value};

/// A decoded value. Objects keep their class name and fields, since the classes are private ones.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Null,
    Bool(bool),
    Int(i64),
    /// Above `i64::MAX`: object ids and trait bits can be.
    Big(u64),
    Real(f64),
    Text(String),
    Bytes(Vec<u8>),
    List(Vec<Node>),
    Map(Vec<(Node, Node)>),
    Object { class: String, fields: Vec<(String, Node)> },
}

const MAX_DEPTH: usize = 60;
/// More values than any screen has: an archive can name one object many times over.
const MAX_NODES: usize = 400_000;
const ARCHIVE_LAYERS: usize = 4;

impl Node {
    /// A field of an object, or the value of a text key in a map.
    pub fn get(&self, name: &str) -> Option<&Node> {
        match self {
            Node::Object { fields, .. } => fields.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            Node::Map(pairs) => pairs.iter().find(|(k, _)| matches!(k, Node::Text(t) if t == name)).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn class(&self) -> &str {
        match self {
            Node::Object { class, .. } => class,
            _ => "",
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            Node::Int(i) => Some(*i),
            Node::Bool(b) => Some(i64::from(*b)),
            _ => None,
        }
    }

    pub fn bits(&self) -> Option<u64> {
        match self {
            Node::Int(i) => Some(*i as u64),
            Node::Big(u) => Some(*u),
            _ => None,
        }
    }

    pub fn list(&self) -> &[Node] {
        match self {
            Node::List(l) => l,
            _ => &[],
        }
    }

    /// Readable text: strings, attributed strings, numbers.
    pub fn text(&self) -> Option<String> {
        match self {
            Node::Text(t) => Some(t.clone()),
            Node::Int(i) => Some(i.to_string()),
            Node::Big(u) => Some(u.to_string()),
            Node::Real(r) => Some(r.to_string()),
            Node::Object { class, .. } if class.contains("AttributedString") => self.get("NSString")?.text(),
            _ => None,
        }
    }
}

/// Decodes `bytes`, and any archive wrapped inside it as plain data.
pub fn decode_layers(bytes: &[u8]) -> Result<Node> {
    let mut node = decode(bytes)?;
    for _ in 0..ARCHIVE_LAYERS {
        match &node {
            Node::Bytes(inner) if inner.starts_with(b"bplist00") => node = decode(inner)?,
            _ => return Ok(node),
        }
    }
    bail!("archive nested too deep")
}

pub fn decode(bytes: &[u8]) -> Result<Node> {
    let plist = Value::from_reader(std::io::Cursor::new(bytes)).map_err(|e| anyhow!("not a plist: {e}"))?;
    let top = plist.as_dictionary().ok_or_else(|| anyhow!("archive is not a dictionary"))?;
    let objects = top.get("$objects").and_then(Value::as_array).ok_or_else(|| anyhow!("archive has no objects"))?;
    let root = top
        .get("$top")
        .and_then(Value::as_dictionary)
        .and_then(|t| t.get("root").or_else(|| t.values().next()))
        .ok_or_else(|| anyhow!("archive has no root"))?;
    Table { objects, open: RefCell::default(), count: Cell::new(0) }.resolve(root, 0)
}

struct Table<'a> {
    objects: &'a [Value],
    /// The objects being read now. One that refers back to itself ends there.
    open: RefCell<Vec<u64>>,
    count: Cell<usize>,
}

impl Table<'_> {
    fn resolve(&self, value: &Value, depth: usize) -> Result<Node> {
        if depth > MAX_DEPTH {
            bail!("archive nested too deep");
        }
        self.count.set(self.count.get() + 1);
        if self.count.get() > MAX_NODES {
            bail!("archive too large");
        }
        Ok(match value {
            Value::Uid(uid) => {
                let n = uid.get();
                let object = self.objects.get(n as usize).ok_or_else(|| anyhow!("archive points outside itself"))?;
                if self.open.borrow().contains(&n) {
                    return Ok(Node::Null);
                }
                self.open.borrow_mut().push(n);
                let node = self.resolve(object, depth + 1);
                self.open.borrow_mut().pop();
                return node;
            }
            Value::String(s) if s == "$null" => Node::Null,
            Value::String(s) => Node::Text(s.clone()),
            Value::Boolean(b) => Node::Bool(*b),
            Value::Real(r) => Node::Real(*r),
            Value::Integer(i) => match i.as_signed() {
                Some(s) => Node::Int(s),
                None => Node::Big(i.as_unsigned().unwrap_or_default()),
            },
            Value::Data(d) => Node::Bytes(d.clone()),
            Value::Array(a) => Node::List(a.iter().map(|v| self.resolve(v, depth + 1)).collect::<Result<_>>()?),
            Value::Dictionary(d) => self.object(d, depth)?,
            _ => Node::Null,
        })
    }

    fn members(&self, d: &Dictionary, key: &str, depth: usize) -> Result<Vec<Node>> {
        let list = d.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        list.iter().map(|v| self.resolve(v, depth + 1)).collect()
    }

    fn object(&self, d: &Dictionary, depth: usize) -> Result<Node> {
        let class = match d.get("$class") {
            Some(Value::Uid(uid)) => self
                .objects
                .get(uid.get() as usize)
                .and_then(Value::as_dictionary)
                .and_then(|c| c.get("$classname"))
                .and_then(Value::as_string)
                .unwrap_or("?")
                .to_string(),
            _ => String::new(),
        };
        if d.contains_key("NS.keys") {
            let keys = self.members(d, "NS.keys", depth)?;
            let values = self.members(d, "NS.objects", depth)?;
            return Ok(Node::Map(keys.into_iter().zip(values).collect()));
        }
        if d.contains_key("NS.objects") {
            return Ok(Node::List(self.members(d, "NS.objects", depth)?));
        }
        for key in ["NS.string", "NS.data"] {
            if let Some(v) = d.get(key) {
                return self.resolve(v, depth + 1);
            }
        }
        let fields = d
            .iter()
            .filter(|(k, _)| *k != "$class")
            .map(|(k, v)| Ok((k.clone(), self.resolve(v, depth + 1)?)))
            .collect::<Result<_>>()?;
        Ok(Node::Object { class, fields })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use plist::Uid;

    fn uid(n: u64) -> Value {
        Value::Uid(Uid::new(n))
    }

    fn dict(pairs: Vec<(&str, Value)>) -> Value {
        Value::Dictionary(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    /// Writes a [`Node`] back as an archive, so tests can make the service's answers.
    pub fn encode(node: &Node) -> Vec<u8> {
        fn put(n: &Node, out: &mut Vec<Value>) -> Value {
            let class = |name: &str, out: &mut Vec<Value>| {
                out.push(dict(vec![("$classname", name.into())]));
                uid(out.len() as u64 - 1)
            };
            let v = match n {
                Node::Null => return uid(0),
                Node::Bool(b) => Value::Boolean(*b),
                Node::Int(i) => Value::Integer((*i).into()),
                Node::Big(u) => Value::Integer((*u).into()),
                Node::Real(r) => Value::Real(*r),
                Node::Text(t) => t.as_str().into(),
                Node::Bytes(b) => Value::Data(b.clone()),
                Node::List(l) => {
                    let items = l.iter().map(|i| put(i, out)).collect();
                    let c = class("NSArray", out);
                    dict(vec![("NS.objects", Value::Array(items)), ("$class", c)])
                }
                Node::Map(m) => {
                    let keys = m.iter().map(|(k, _)| put(k, out)).collect();
                    let values = m.iter().map(|(_, v)| put(v, out)).collect();
                    let c = class("NSDictionary", out);
                    dict(vec![("NS.keys", Value::Array(keys)), ("NS.objects", Value::Array(values)), ("$class", c)])
                }
                Node::Object { class: name, fields } => {
                    let mut d: Vec<(&str, Value)> = fields.iter().map(|(k, v)| (k.as_str(), put(v, out))).collect();
                    d.push(("$class", class(name, out)));
                    dict(d)
                }
            };
            out.push(v);
            uid(out.len() as u64 - 1)
        }
        let mut objects = vec![Value::String("$null".into())];
        let root = put(node, &mut objects);
        let archive = dict(vec![
            ("$archiver", "NSKeyedArchiver".into()),
            ("$version", Value::Integer(100000.into())),
            ("$top", dict(vec![("root", root)])),
            ("$objects", Value::Array(objects)),
        ]);
        let mut bytes = Vec::new();
        archive.to_writer_binary(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn reads_back_nested_values_through_wrapping_layers() {
        let node = Node::Map(vec![
            (Node::Int(3), Node::Text("저장".into())),
            (Node::Int(77), Node::Big(u64::MAX)),
            (Node::Text("o".into()), Node::Object { class: "Thing".into(), fields: vec![("pid".into(), Node::Int(7))] }),
            (Node::Text("l".into()), Node::List(vec![Node::Null, Node::Bool(true)])),
        ]);
        assert_eq!(decode(&encode(&node)).unwrap(), node);
        let wrapped = encode(&Node::Bytes(encode(&node)));
        assert_eq!(decode_layers(&wrapped).unwrap(), node);
    }

    #[test]
    fn a_self_reference_ends_there() {
        let looped = dict(vec![
            ("$top", dict(vec![("root", uid(1))])),
            ("$objects", Value::Array(vec!["$null".into(), dict(vec![("me", uid(1))])])),
        ]);
        let mut bytes = Vec::new();
        looped.to_writer_binary(&mut bytes).unwrap();
        assert_eq!(decode(&bytes).unwrap().get("me"), Some(&Node::Null));
        assert!(decode(b"junk").is_err());
    }
}
