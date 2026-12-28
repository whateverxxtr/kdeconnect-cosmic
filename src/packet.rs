use crate::config::RemoteCommandEntry;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkPacket {
    pub id: Value,
    #[serde(rename = "type")]
    pub packet_type: String,
    pub body: Value,
    #[serde(rename = "payloadSize", skip_serializing_if = "Option::is_none")]
    pub payload_size: Option<i64>,
    #[serde(rename = "payloadTransferInfo", skip_serializing_if = "Option::is_none")]
    pub payload_transfer_info: Option<Value>,
}

pub const PROTOCOL_VERSION: u64 = 8;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// KDE Connect protokolü kurallarına göre cihaz adını temizler (1-32 karakter, yasak noktalama yok).
pub fn sanitize_device_name(raw: &str) -> String {
    const FORBIDDEN: &[char] = &[
        '"', '\'', ',', ';', ':', '.', '!', '?', '(', ')', '[', ']', '<', '>',
    ];
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| !FORBIDDEN.contains(c) && !c.is_control())
        .take(32)
        .collect();
    let clean = clean.trim().to_string();
    if clean.is_empty() {
        "CachyOS-COSMIC".to_string()
    } else {
        clean
    }
}

fn incoming_capabilities() -> Vec<&'static str> {
    vec![
        "kdeconnect.ping",
        "kdeconnect.battery",
        "kdeconnect.connectivity_report",
        "kdeconnect.notification",
        "kdeconnect.sms.messages",
        "kdeconnect.sms.attachment_file",
        "kdeconnect.clipboard",
        "kdeconnect.clipboard.connect",
        "kdeconnect.contacts.response_uids_timestamps",
        "kdeconnect.contacts.response_all_uids_timestamps",
        "kdeconnect.contacts.response_vcards",
        "kdeconnect.share.request",
        "kdeconnect.telephony",
        "kdeconnect.mpris",
        "kdeconnect.mpris.request",
        "kdeconnect.systemvolume.request",
        "kdeconnect.runcommand",
        "kdeconnect.runcommand.request",
        "kdeconnect.mousepad.request",
        "kdeconnect.presenter",
        "kdeconnect.sftp",
        "kdeconnect.lock.request",
        "kdeconnect.photo",
    ]
}

fn outgoing_capabilities() -> Vec<&'static str> {
    vec![
        "kdeconnect.ping",
        "kdeconnect.battery.request",
        "kdeconnect.connectivity_report.request",
        "kdeconnect.notification.request",
        "kdeconnect.notification.reply",
        "kdeconnect.notification.action",
        "kdeconnect.sms.request",
        "kdeconnect.sms.request_conversations",
        "kdeconnect.sms.request_conversation",
        "kdeconnect.sms.request_attachment",
        "kdeconnect.telephony.request_mute",
        "kdeconnect.clipboard",
        "kdeconnect.clipboard.connect",
        "kdeconnect.contacts.request_all_uids_timestamps",
        "kdeconnect.contacts.request_vcards_by_uid",
        "kdeconnect.share.request",
        "kdeconnect.findmyphone.request",
        "kdeconnect.mpris",
        "kdeconnect.mpris.request",
        "kdeconnect.systemvolume",
        "kdeconnect.runcommand",
        "kdeconnect.runcommand.request",
        "kdeconnect.mousepad.echo",
        "kdeconnect.mousepad.keyboardstate",
        "kdeconnect.sftp.request",
        "kdeconnect.lock",
        "kdeconnect.photo.request",
    ]
}

impl NetworkPacket {
    pub fn new(packet_type: &str, body: Value) -> Self {
        Self {
            id: json!(now_ms()),
            packet_type: packet_type.to_string(),
            body,
            payload_size: None,
            payload_transfer_info: None,
        }
    }

    /// UDP keşif ve v7/v8 uyumlu kimlik paketi.
    pub fn identity(device_id: &str, device_name: &str, tcp_port: u16) -> Self {
        let safe_name = sanitize_device_name(device_name);
        Self::new(
            "kdeconnect.identity",
            json!({
                "deviceId": device_id,
                "deviceName": safe_name,
                "deviceType": "desktop",
                "protocolVersion": PROTOCOL_VERSION,
                "tcpPort": tcp_port,
                "incomingCapabilities": incoming_capabilities(),
                "outgoingCapabilities": outgoing_capabilities()
            }),
        )
    }

    /// Giden TCP bağlantısında TLS öncesi gönderilen bağlantı paketi (hem v7 hem v8 uyumlu).
    pub fn connection_identity(
        device_id: &str,
        device_name: &str,
        tcp_port: u16,
        target_device_id: Option<&str>,
        target_protocol_version: Option<u64>,
    ) -> Self {
        let safe_name = sanitize_device_name(device_name);
        let mut body = json!({
            "deviceId": device_id,
            "deviceName": safe_name,
            "deviceType": "desktop",
            "protocolVersion": PROTOCOL_VERSION,
            "tcpPort": tcp_port,
            "incomingCapabilities": incoming_capabilities(),
            "outgoingCapabilities": outgoing_capabilities()
        });
        if let Some(map) = body.as_object_mut() {
            if let Some(tid) = target_device_id {
                if !tid.is_empty() {
                    map.insert("targetDeviceId".to_string(), json!(tid));
                }
            }
            if let Some(tver) = target_protocol_version {
                if tver >= 7 {
                    map.insert("targetProtocolVersion".to_string(), json!(tver));
                }
            }
        }
        Self::new("kdeconnect.identity", body)
    }

    /// Protokol v8: TLS kurulduktan hemen sonra şifreli kanalda gönderilen tam kimlik paketi.
    pub fn encrypted_identity(device_id: &str, device_name: &str) -> Self {
        let safe_name = sanitize_device_name(device_name);
        Self::new(
            "kdeconnect.identity",
            json!({
                "deviceId": device_id,
                "deviceName": safe_name,
                "deviceType": "desktop",
                "protocolVersion": PROTOCOL_VERSION,
                "incomingCapabilities": incoming_capabilities(),
                "outgoingCapabilities": outgoing_capabilities()
            }),
        )
    }

    pub fn pair(pair: bool) -> Self {
        Self::new("kdeconnect.pair", json!({ "pair": pair }))
    }

    pub fn pair_request(_protocol_version: u64) -> Self {
        // Protokol v8 eşleştirme isteklerinde `timestamp` (saniye) zorunludur;
        // v7 cihazlar bilinmeyen alanları güvenle yok sayar.
        Self::new(
            "kdeconnect.pair",
            json!({
                "pair": true,
                "timestamp": now_secs()
            }),
        )
    }

    pub fn ping(msg: &str) -> Self {
        Self::new("kdeconnect.ping", json!({ "message": msg }))
    }

    pub fn battery_request() -> Self {
        Self::new("kdeconnect.battery.request", json!({ "request": true }))
    }

    pub fn connectivity_request() -> Self {
        Self::new("kdeconnect.connectivity_report.request", json!({}))
    }

    pub fn find_my_phone() -> Self {
        Self::new("kdeconnect.findmyphone.request", json!({}))
    }

    pub fn lock_state(is_locked: bool) -> Self {
        Self::new("kdeconnect.lock", json!({ "isLocked": is_locked }))
    }

    pub fn photo_request() -> Self {
        Self::new("kdeconnect.photo.request", json!({}))
    }

    pub fn clipboard(content: &str) -> Self {
        Self::new("kdeconnect.clipboard", json!({ "content": content }))
    }

    pub fn notification_request_all() -> Self {
        Self::new(
            "kdeconnect.notification.request",
            json!({ "request": true }),
        )
    }

    pub fn notification_cancel(notif_id: &str) -> Self {
        Self::new(
            "kdeconnect.notification.request",
            json!({ "cancel": notif_id }),
        )
    }

    pub fn notification_action(notif_id: &str, action: &str) -> Self {
        Self::new(
            "kdeconnect.notification.action",
            json!({
                "key": notif_id,
                "action": action
            }),
        )
    }

    pub fn notification_reply(reply_id: &str, message: &str) -> Self {
        Self::new(
            "kdeconnect.notification.reply",
            json!({
                "requestReplyId": reply_id,
                "message": message
            }),
        )
    }

    pub fn share_url(url: &str) -> Self {
        Self::new("kdeconnect.share.request", json!({ "url": url }))
    }

    pub fn share_file(filename: &str, size: i64, port: u16, mtime_ms: i64) -> Self {
        Self {
            id: json!(now_ms()),
            packet_type: "kdeconnect.share.request".to_string(),
            body: json!({
                "filename": filename,
                "creationTime": mtime_ms,
                "lastModified": mtime_ms,
                "numberOfFiles": 1,
                "totalPayloadSize": size
            }),
            payload_size: Some(size),
            payload_transfer_info: Some(json!({ "port": port })),
        }
    }

    pub fn contacts_request_uids() -> Self {
        Self::new("kdeconnect.contacts.request_all_uids_timestamps", json!({}))
    }

    pub fn contacts_request_vcards(uids: &[String]) -> Self {
        Self::new(
            "kdeconnect.contacts.request_vcards_by_uid",
            json!({ "uids": uids }),
        )
    }

    pub fn sms_request_conversations() -> Self {
        Self::new("kdeconnect.sms.request_conversations", json!({}))
    }

    pub fn sms_request_conversation(thread_id: i64) -> Self {
        Self::new(
            "kdeconnect.sms.request_conversation",
            json!({
                "threadID": thread_id,
                "numberToRequest": 50
            }),
        )
    }

    pub fn sms_request_attachment(part_id: i64, unique_identifier: &str) -> Self {
        Self::new(
            "kdeconnect.sms.request_attachment",
            json!({
                "part_id": part_id,
                "unique_identifier": unique_identifier
            }),
        )
    }

    pub fn telephony_mute() -> Self {
        Self::new("kdeconnect.telephony.request_mute", json!({ "action": "mute" }))
    }

    pub fn sms_send(phone_number: &str, message_body: &str) -> Self {
        Self::new(
            "kdeconnect.sms.request",
            json!({
                "version": 2,
                "sendSms": true,
                "phoneNumber": phone_number,
                "addresses": [{ "address": phone_number }],
                "messageBody": message_body
            }),
        )
    }

    pub fn mpris_body(body: Value) -> Self {
        Self::new("kdeconnect.mpris", body)
    }

    pub fn mpris_request_players() -> Self {
        Self::new(
            "kdeconnect.mpris.request",
            json!({ "requestPlayerList": true }),
        )
    }

    pub fn mpris_request_state(player: &str) -> Self {
        Self::new(
            "kdeconnect.mpris.request",
            json!({
                "player": player,
                "requestNowPlaying": true,
                "requestVolume": true
            }),
        )
    }

    pub fn mpris_action(player: &str, action: &str) -> Self {
        Self::new(
            "kdeconnect.mpris.request",
            json!({
                "player": player,
                "action": action
            }),
        )
    }

    pub fn mpris_set_volume(player: &str, volume: i64) -> Self {
        Self::new(
            "kdeconnect.mpris.request",
            json!({
                "player": player,
                "setVolume": volume.clamp(0, 100)
            }),
        )
    }

    pub fn systemvolume_body(body: Value) -> Self {
        Self::new("kdeconnect.systemvolume", body)
    }

    pub fn runcommand_list(commands: &[RemoteCommandEntry]) -> Self {
        let mut map = BTreeMap::new();
        for c in commands {
            if !c.id.trim().is_empty() && !c.name.trim().is_empty() && !c.command.trim().is_empty()
            {
                map.insert(
                    c.id.clone(),
                    json!({
                        "name": c.name,
                        "command": c.command
                    }),
                );
            }
        }
        let serialized = serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_string());
        Self::new(
            "kdeconnect.runcommand",
            json!({
                "commandList": serialized,
                "canAddCommand": true
            }),
        )
    }

    pub fn mousepad_keyboard_state(enabled: bool) -> Self {
        Self::new(
            "kdeconnect.mousepad.keyboardstate",
            json!({ "state": enabled }),
        )
    }

    pub fn mousepad_echo(body: Value) -> Self {
        Self::new("kdeconnect.mousepad.echo", body)
    }

    pub fn sftp_start_browsing() -> Self {
        Self::new(
            "kdeconnect.sftp.request",
            json!({ "startBrowsing": true }),
        )
    }

    pub fn to_wire(&self) -> Result<String> {
        let mut s = serde_json::to_string(self)?;
        s.push('\n');
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_forbidden_device_name_chars() {
        assert_eq!(sanitize_device_name("CachyOS: [COSMIC]!"), "CachyOS COSMIC");
        assert_eq!(sanitize_device_name("   \"'<>()   "), "CachyOS-COSMIC");
        assert_eq!(sanitize_device_name("a".repeat(45).as_str()).len(), 32);
    }

    #[test]
    fn builds_v8_connection_and_encrypted_identity_packets() {
        let conn = NetworkPacket::connection_identity(
            "11223344556677889900aabbccddeeff",
            "My.PC!",
            1716,
            Some("phone_device_id_123456789012345678"),
            Some(8),
        );
        assert_eq!(conn.packet_type, "kdeconnect.identity");
        assert_eq!(conn.body["protocolVersion"], 8);
        assert_eq!(conn.body["deviceName"], "MyPC");
        assert_eq!(conn.body["tcpPort"], 1716);
        assert_eq!(
            conn.body["targetDeviceId"],
            "phone_device_id_123456789012345678"
        );
        assert_eq!(conn.body["targetProtocolVersion"], 8);

        let enc = NetworkPacket::encrypted_identity("11223344556677889900aabbccddeeff", "MyPC");
        assert_eq!(enc.body["protocolVersion"], 8);
        assert!(enc.body.get("tcpPort").is_none());
        assert!(enc.to_wire().unwrap().ends_with('\n'));
    }

    #[test]
    fn pair_request_always_includes_timestamp_for_v8_compat() {
        let p8 = NetworkPacket::pair_request(8);
        assert_eq!(p8.body["pair"], true);
        assert!(p8.body["timestamp"].as_i64().unwrap_or(0) > 1_600_000_000);

        let p7 = NetworkPacket::pair_request(7);
        assert_eq!(p7.body["pair"], true);
        assert!(p7.body["timestamp"].as_i64().unwrap_or(0) > 1_600_000_000);
    }

    #[test]
    fn builds_serialized_runcommand_list_packet() {
        let cmds = vec![RemoteCommandEntry {
            id: "c1".into(),
            name: "Kilitle".into(),
            command: "loginctl lock-session".into(),
        }];
        let pkt = NetworkPacket::runcommand_list(&cmds);
        assert_eq!(pkt.packet_type, "kdeconnect.runcommand");
        let list_str = pkt.body["commandList"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(list_str).unwrap();
        assert_eq!(parsed["c1"]["name"], "Kilitle");
    }
}
