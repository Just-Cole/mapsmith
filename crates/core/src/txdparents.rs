//! Texture dictionaries share parents: a wall looks in its own .ytd, then its parent's, and
//! so on. The game lists these in gtxd.meta, gtxd.ymt and vehicles.meta.

use crate::hash::name_hash;
use crate::{Error, Result};

const RBF0: &[u8] = b"RBF0";

/// (child, parent) pairs from any of those files.
pub fn read(data: &[u8]) -> Result<Vec<(u32, u32)>> {
    let pairs = if data.starts_with(RBF0) { read_rbf(data)? } else { read_xml(&String::from_utf8_lossy(data)) };
    Ok(pairs.into_iter().filter(|(c, p)| !c.is_empty() && !p.is_empty() && !c.eq_ignore_ascii_case(p)).map(|(c, p)| (name_hash(&c), name_hash(&p))).collect())
}

fn read_xml(xml: &str) -> Vec<(String, String)> {
    let tag = |s: &str, t: &str| Some(s.split_once(&format!("<{t}>"))?.1.split_once(&format!("</{t}>"))?.0.trim().to_string());
    let Some(list) = xml.split_once("<txdRelationships>").and_then(|x| x.1.split_once("</txdRelationships>")) else { return vec![] };
    list.0.split("</Item>").flat_map(|i| i.split("</item>")).filter_map(|i| Some((tag(i, "child")?, tag(i, "parent")?))).collect()
}

struct Bytes<'a>(&'a [u8]);
impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::OutOfBounds("RBF"))?;
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<usize> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize)
    }
}

/// RBF is a stream of tags. Each tag's name is spelled out the first time it's used.
fn read_rbf(data: &[u8]) -> Result<Vec<(String, String)>> {
    let mut b = Bytes(&data[4..]);
    let mut names: Vec<String> = vec![];
    let mut open: Vec<String> = vec![];
    let (mut child, mut parent) = (String::new(), String::new());
    let mut out = vec![];
    while !b.0.is_empty() {
        let id = b.u8()?;
        let kind = b.u8()?;
        let mut text = None;
        match id {
            0xFF => {
                let Some(name) = open.pop() else { break };
                if name.eq_ignore_ascii_case("item") {
                    out.push((std::mem::take(&mut child), std::mem::take(&mut parent)));
                }
                if open.is_empty() {
                    break;
                }
            }
            0xFD => {
                let n = u32::from_le_bytes(b.take(4)?.try_into().unwrap()) as usize;
                text = open.last().cloned().zip(Some(b.take(n)?));
            }
            _ => {
                if id as usize == names.len() {
                    let n = b.u16()?;
                    names.push(String::from_utf8_lossy(b.take(n)?).into_owned());
                }
                let name = names.get(id as usize).ok_or_else(|| Error::Format("RBF uses a name it never defined".into()))?.clone();
                match kind {
                    0 => {
                        b.take(6)?;
                        open.push(name);
                    }
                    0x10 | 0x40 => drop(b.take(4)?),
                    0x20 | 0x30 => {}
                    0x50 => drop(b.take(12)?),
                    0x60 => {
                        let n = b.u16()?;
                        text = Some((name, b.take(n)?));
                    }
                    k => return Err(Error::Unsupported(format!("RBF value type {k:#x}"))),
                }
            }
        }
        if let Some((name, v)) = text {
            let v = String::from_utf8_lossy(v).trim_matches('\0').trim().to_string();
            match name.as_str() {
                "child" => child = v,
                "parent" => parent = v,
                _ => {}
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_and_binary_agree() {
        let want = vec![(name_hash("house_a"), name_hash("shared")), (name_hash("house_b"), name_hash("house_a"))];
        let xml = "<CMapParentTxds>\n<txdRelationships>\n<Item><parent>shared</parent><child>House_A</child></Item>\n<Item><child>house_b</child><parent>house_a</parent></Item></txdRelationships></CMapParentTxds>";
        assert_eq!(read(xml.as_bytes()).unwrap(), want);

        let mut b = RBF0.to_vec();
        let mut names: Vec<&str> = vec![];
        let mut open = |b: &mut Vec<u8>, n: &'static str| {
            let i = names.iter().position(|x| *x == n).unwrap_or(names.len());
            b.extend([i as u8, 0]);
            if i == names.len() {
                names.push(n);
                b.extend((n.len() as u16).to_le_bytes());
                b.extend(n.as_bytes());
            }
            b.extend([0; 6]);
        };
        open(&mut b, "CMapParentTxds");
        open(&mut b, "txdRelationships");
        for (p, c) in [("shared", "house_a"), ("house_a", "house_b")] {
            open(&mut b, "item");
            for (tag, v) in [("parent", p), ("child", c)] {
                open(&mut b, tag);
                b.extend([0xFD, 0xFF]);
                b.extend((v.len() as u32 + 1).to_le_bytes());
                b.extend(v.as_bytes());
                b.push(0);
                b.extend([0xFF, 0xFF]);
            }
            b.extend([0xFF, 0xFF]);
        }
        b.extend([0xFF; 4]);
        assert_eq!(read(&b).unwrap(), want);
        (0..b.len()).for_each(|n| drop(read(&b[..n])));
    }
}
