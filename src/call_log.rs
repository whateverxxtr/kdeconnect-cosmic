use crate::contacts::normalize_phone;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const MAX_CALL_HISTORY: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallKind {
    Incoming,
    Missed,
    RepliedSms,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallLogEntry {
    pub peer_name: String,
    pub caller: String,
    pub number: String,
    pub kind: CallKind,
    pub date_ms: i64,
    #[serde(default)]
    pub replied_text: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct CallHistory {
    pub entries: Vec<CallLogEntry>,
}

fn same_caller(a: &CallLogEntry, caller: &str, number: &str) -> bool {
    if !number.is_empty() && !a.number.is_empty() {
        return normalize_phone(&a.number) == normalize_phone(number);
    }
    !caller.is_empty() && a.caller.eq_ignore_ascii_case(caller)
}

impl CallHistory {
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join("call_history.json");
        let entries = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<CallLogEntry>>(&s).ok())
            .unwrap_or_default();
        Self { entries }
    }

    pub fn save(&self, state_dir: &Path) {
        let path = state_dir.join("call_history.json");
        if let Ok(json) = serde_json::to_string_pretty(&self.entries) {
            let _ = fs::write(path, json);
        }
    }

    /// Yeni bir gelen aramayı kaydeder (10 saniye içindeki tekrar ringing paketlerini birleştirir).
    pub fn record_ringing(&mut self, peer_name: &str, caller: &str, number: &str, date_ms: i64) {
        if let Some(top) = self.entries.first_mut() {
            if same_caller(top, caller, number)
                && (date_ms - top.date_ms).abs() < 12_000
                && top.kind == CallKind::Incoming
            {
                if !caller.is_empty() {
                    top.caller = caller.to_string();
                }
                return;
            }
        }
        self.entries.insert(
            0,
            CallLogEntry {
                peer_name: peer_name.to_string(),
                caller: caller.to_string(),
                number: number.to_string(),
                kind: CallKind::Incoming,
                date_ms,
                replied_text: None,
            },
        );
        self.entries.truncate(MAX_CALL_HISTORY);
    }

    /// Cevapsız aramayı kaydeder; son 90 saniyede aynı kişiden gelen çalma kaydı varsa onu `Missed` yapar.
    pub fn record_missed(&mut self, peer_name: &str, caller: &str, number: &str, date_ms: i64) {
        if let Some(existing) = self.entries.iter_mut().take(5).find(|e| {
            same_caller(e, caller, number)
                && (date_ms - e.date_ms).abs() < 90_000
                && e.kind == CallKind::Incoming
        }) {
            existing.kind = CallKind::Missed;
            existing.date_ms = date_ms;
            if !caller.is_empty() {
                existing.caller = caller.to_string();
            }
            return;
        }
        self.entries.insert(
            0,
            CallLogEntry {
                peer_name: peer_name.to_string(),
                caller: caller.to_string(),
                number: number.to_string(),
                kind: CallKind::Missed,
                date_ms,
                replied_text: None,
            },
        );
        self.entries.truncate(MAX_CALL_HISTORY);
    }

    /// Gelen veya cevapsız aramaya hızlı SMS ile dönüldüğünde geçmiş kaydını günceller.
    pub fn record_sms_reply(
        &mut self,
        peer_name: &str,
        caller: &str,
        number: &str,
        reply_text: &str,
        date_ms: i64,
    ) {
        if let Some(existing) = self
            .entries
            .iter_mut()
            .take(8)
            .find(|e| same_caller(e, caller, number))
        {
            existing.kind = CallKind::RepliedSms;
            existing.replied_text = Some(reply_text.to_string());
            return;
        }
        self.entries.insert(
            0,
            CallLogEntry {
                peer_name: peer_name.to_string(),
                caller: caller.to_string(),
                number: number.to_string(),
                kind: CallKind::RepliedSms,
                date_ms,
                replied_text: Some(reply_text.to_string()),
            },
        );
        self.entries.truncate(MAX_CALL_HISTORY);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_ringing_to_missed_and_records_sms_reply() {
        let mut h = CallHistory::default();
        h.record_ringing("S22 Ultra", "Ahmet", "+905321112233", 10_000);
        // Tekrar ringing dedup edilmeli
        h.record_ringing("S22 Ultra", "Ahmet", "0532 111 22 33", 12_000);
        assert_eq!(h.entries.len(), 1);
        assert_eq!(h.entries[0].kind, CallKind::Incoming);

        // Cevapsıza düşmeli
        h.record_missed("S22 Ultra", "Ahmet", "+905321112233", 40_000);
        assert_eq!(h.entries.len(), 1);
        assert_eq!(h.entries[0].kind, CallKind::Missed);

        // SMS ile dönünce güncellenmeli
        h.record_sms_reply(
            "S22 Ultra",
            "Ahmet",
            "05321112233",
            "Toplantıdayım",
            45_000,
        );
        assert_eq!(h.entries.len(), 1);
        assert_eq!(h.entries[0].kind, CallKind::RepliedSms);
        assert_eq!(h.entries[0].replied_text.as_deref(), Some("Toplantıdayım"));
    }
}
