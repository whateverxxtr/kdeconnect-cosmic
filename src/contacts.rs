use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct ContactBook {
    pub by_norm_phone: HashMap<String, String>,
    pub raw_by_norm: HashMap<String, String>,
}

fn strip_bidi_and_controls(raw: &str) -> String {
    raw.chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200E}'
                        | '\u{200F}'
                        | '\u{202A}'
                        | '\u{202B}'
                        | '\u{202C}'
                        | '\u{202D}'
                        | '\u{202E}'
                        | '\u{2066}'
                        | '\u{2067}'
                        | '\u{2068}'
                        | '\u{2069}'
                        | '\u{FEFF}'
                )
        })
        .collect()
}

fn strip_tel_uri(raw: &str) -> &str {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let without_scheme = if lower.starts_with("tel:") || lower.starts_with("sip:") {
        &trimmed[4..]
    } else {
        trimmed
    };
    without_scheme
        .split(';')
        .next()
        .unwrap_or(without_scheme)
        .trim()
}

pub fn normalize_phone(raw: &str) -> String {
    let clean = strip_bidi_and_controls(raw);
    let core = strip_tel_uri(&clean);
    let digits: String = core.chars().filter(|c| c.is_ascii_digit()).collect();
    let has_letters = core.chars().any(|c| c.is_alphabetic());

    if !has_letters && digits.len() >= 10 {
        digits[digits.len() - 10..].to_string()
    } else if !has_letters && digits.len() >= 3 {
        digits
    } else {
        core.to_uppercase()
    }
}

fn decode_quoted_printable(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn unfold_vcard_lines(vcard: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut qp_continuation = false;

    for raw in vcard.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        if qp_continuation {
            if let Some(last) = lines.last_mut() {
                if let Some(stripped) = raw.strip_suffix('=') {
                    last.push_str(stripped);
                    qp_continuation = true;
                } else {
                    last.push_str(raw);
                    qp_continuation = false;
                }
                continue;
            }
            qp_continuation = false;
        }

        if (raw.starts_with(' ') || raw.starts_with('\t')) && !lines.is_empty() {
            if let Some(last) = lines.last_mut() {
                last.push_str(&raw[1..]);
            }
            continue;
        }

        let upper = raw.to_ascii_uppercase();
        let is_qp = upper.contains("QUOTED-PRINTABLE");
        if is_qp && raw.ends_with('=') {
            lines.push(raw.trim_end_matches('=').to_string());
            qp_continuation = true;
        } else {
            lines.push(raw.to_string());
        }
    }

    lines
}

pub fn parse_vcard(vcard: &str) -> Option<(String, Vec<String>)> {
    let mut fn_name: Option<String> = None;
    let mut n_fallback: Option<String> = None;
    let mut org_fallback: Option<String> = None;
    let mut phones: Vec<String> = Vec::new();

    for line in unfold_vcard_lines(vcard) {
        let Some((header, value)) = line.split_once(':') else {
            continue;
        };
        let header_upper = header.to_ascii_uppercase();
        let prop = header_upper
            .split(';')
            .next()
            .unwrap_or("")
            .split('.')
            .next_back()
            .unwrap_or("");
        let is_qp = header_upper.contains("QUOTED-PRINTABLE");

        let decoded_val = if is_qp {
            decode_quoted_printable(value)
        } else {
            value.replace(r"\;", ";").replace(r"\,", ",")
        };

        match prop {
            "FN" => {
                let clean = strip_bidi_and_controls(&decoded_val).trim().to_string();
                if !clean.is_empty() {
                    fn_name = Some(clean);
                }
            }
            "N" if n_fallback.is_none() => {
                let clean = strip_bidi_and_controls(&decoded_val);
                let parts: Vec<&str> = clean.split(';').collect();
                let family = parts.first().copied().unwrap_or("").trim();
                let given = parts.get(1).copied().unwrap_or("").trim();
                let combined = format!("{} {}", given, family).trim().to_string();
                if !combined.is_empty() {
                    n_fallback = Some(combined);
                } else {
                    let any = parts
                        .into_iter()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !any.is_empty() {
                        n_fallback = Some(any);
                    }
                }
            }
            "ORG" if org_fallback.is_none() => {
                let clean = strip_bidi_and_controls(&decoded_val)
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !clean.is_empty() {
                    org_fallback = Some(clean);
                }
            }
            "TEL" => {
                let clean = strip_bidi_and_controls(&decoded_val);
                let num = strip_tel_uri(&clean).to_string();
                if !num.is_empty() {
                    phones.push(num);
                }
            }
            _ => {}
        }
    }

    let name = fn_name.or(n_fallback).or(org_fallback)?;
    if phones.is_empty() {
        return None;
    }
    Some((name, phones))
}

impl ContactBook {
    pub fn load_cache(path: &Path) -> Self {
        let map = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self {
            by_norm_phone: map,
            raw_by_norm: HashMap::new(),
        }
    }

    pub fn save_cache(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(&self.by_norm_phone) {
            let _ = fs::write(path, json);
        }
    }

    pub fn len(&self) -> usize {
        self.by_norm_phone.len()
    }

    pub fn merge_vcard(&mut self, vcard: &str) -> bool {
        let Some((name, phones)) = parse_vcard(vcard) else {
            return false;
        };
        let mut inserted = false;
        for p in phones {
            let norm = normalize_phone(&p);
            if !norm.is_empty() {
                self.by_norm_phone.insert(norm.clone(), name.clone());
                self.raw_by_norm.insert(norm, p);
                inserted = true;
            }
        }
        inserted
    }

    pub fn resolve(&self, address: &str) -> Option<&str> {
        let norm = normalize_phone(address);
        self.by_norm_phone.get(&norm).map(|s| s.as_str())
    }

    /// Eşitlenmiş rehberde ad veya telefon numarasına göre arama yapar; `(ad, aranabilir_numara)` döndürür.
    pub fn search(&self, query: &str, limit: usize) -> Vec<(String, String)> {
        let q = query.trim().to_lowercase();
        let q_digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
        let mut out: Vec<(String, String)> = self
            .by_norm_phone
            .iter()
            .filter(|(norm, name)| {
                if q.is_empty() {
                    return true;
                }
                name.to_lowercase().contains(&q)
                    || norm.contains(&q)
                    || (!q_digits.is_empty() && norm.contains(&q_digits))
            })
            .map(|(norm, name)| {
                let dial = self.raw_by_norm.get(norm).cloned().unwrap_or_else(|| {
                    if norm.len() == 10 && norm.starts_with('5') {
                        format!("0{}", norm)
                    } else {
                        norm.clone()
                    }
                });
                (name.clone(), dial)
            })
            .collect();
        out.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.1.cmp(&b.1))
        });
        out.truncate(limit);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_samsung_vcard_4_tel_uri_and_turkish_qp() {
        let vcard = "BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:=C3=87a=C4=9Fr=C4=B1 =C5=9Eahin\r\n\
TEL;TYPE=CELL;VALUE=URI:tel:\u{202A}+90 532 123 45 67\u{202C};ext=12\r\n\
END:VCARD\r\n";

        let mut book = ContactBook::default();
        assert!(book.merge_vcard(vcard));
        assert_eq!(book.resolve("+905321234567"), Some("Çağrı Şahin"));
        assert_eq!(book.resolve("0532 123 45 67"), Some("Çağrı Şahin"));
        assert_eq!(book.resolve("5321234567"), Some("Çağrı Şahin"));

        let hits = book.search("çağrı", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, "Çağrı Şahin");
        assert_eq!(hits[0].1, "+90 532 123 45 67");
    }

    #[test]
    fn preserves_alphanumeric_senders_and_org_fallback() {
        assert_eq!(normalize_phone("GARANTI"), "GARANTI");
        assert_eq!(normalize_phone("3535"), "3535");
        let vcard = "BEGIN:VCARD\nVERSION:3.0\nORG:Akbank;Merkez\nitem1.TEL;TYPE=WORK:444 25 25\nEND:VCARD";
        let mut book = ContactBook::default();
        assert!(book.merge_vcard(vcard));
        assert_eq!(book.resolve("4442525"), Some("Akbank Merkez"));
    }
}
