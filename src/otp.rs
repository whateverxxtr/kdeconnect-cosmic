//! Banka, 3D Secure, e-Devlet ve 2FA SMS/bildirimlerinden tek kullanımlık
//! doğrulama / onay kodlarını (OTP) yüksek doğrulukla ayıklar.
//! Kart son 4 hanesi, tutar (TL/USD), tarih, saat, IBAN ve çağrı merkezi
//! numaralarını (0850 / 444) otomatik olarak eler.

const STRONG_KEYWORDS: &[&str] = &[
    "şifre",
    "sifre",
    "kod",
    "onay",
    "doğrulama",
    "dogrulama",
    "otp",
    "tek kullanımlık",
    "tek kullanimlik",
    "3d",
    "secure",
    "güvenlik",
    "guvenlik",
    "giriş",
    "giris",
    "verification",
    "code",
    "passcode",
    "2fa",
    "e-devlet",
    "edevlet",
    "parola",
    "pin",
    "aktivasyon",
    "kimlik",
    "islem",
    "işlem",
];

const NEAR_POSITIVE: &[&str] = &[
    "şifre",
    "sifre",
    "kod",
    "onay",
    "otp",
    "code",
    "pin",
    "passcode",
    "parola",
    "doğrulama",
    "dogrulama",
    "3d",
    "giriş",
    "giris",
    "güvenlik",
    "guvenlik",
];

const BAD_BEFORE: &[&str] = &[
    "****",
    "***",
    "sonu",
    "son 4",
    "kart no",
    "hesap no",
    "musteri no",
    "müşteri no",
    "referans",
    "ref:",
    "ref ",
    "sipariş",
    "siparis",
    "takip",
    "fatura",
    "iban",
    "tl",
    "try",
    "usd",
    "eur",
    "tutar",
    "bakiye",
];

const BAD_AFTER: &[&str] = &[
    "tl",
    "try",
    "usd",
    "eur",
    "gbp",
    "kr",
    "₺",
    "$",
    "€",
    "ile biten",
    "nolu kart",
    "numaralı kart",
    "numarali kart",
    "no'lu kart",
    "nolu hesap",
];

fn tr_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            'İ' => out.push('i'),
            'I' => out.push('ı'),
            other => {
                for lc in other.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

fn slice_chars(chars: &[char], start: usize, end: usize) -> String {
    chars[start.min(chars.len())..end.min(chars.len())]
        .iter()
        .collect()
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let v: Vec<char> = s.chars().collect();
    let start = v.len().saturating_sub(max_chars);
    v[start..].iter().collect()
}

fn head_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub fn extract_otp(text: &str) -> Option<String> {
    let lower = tr_lower(text);
    let has_context = STRONG_KEYWORDS.iter().any(|k| lower.contains(k));
    if !has_context && !lower.contains("g-") {
        return None;
    }

    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut candidates: Vec<(i32, String)> = Vec::new();

    let mut i = 0;
    while i < n {
        if chars[i].is_ascii_digit() {
            let start = i;
            let mut end = i;
            while end < n && chars[end].is_ascii_digit() {
                end += 1;
            }
            let mut raw_token = slice_chars(&chars, start, end);
            let mut token_end = end;

            // WhatsApp / Signal tarzı 3-3 tireli kod (ör. 719-402)
            if raw_token.len() == 3
                && end + 3 < n
                && chars[end] == '-'
                && chars[end + 1..end + 4].iter().all(|c| c.is_ascii_digit())
                && (end + 4 == n || !chars[end + 4].is_ascii_digit())
            {
                raw_token.push_str(&slice_chars(&chars, end + 1, end + 4));
                token_end = end + 4;
            }

            i = token_end;

            if !(4..=8).contains(&raw_token.len()) {
                continue;
            }

            let prev_ch = if start > 0 { chars[start - 1] } else { ' ' };
            let next_ch = if token_end < n { chars[token_end] } else { ' ' };

            if matches!(prev_ch, '+' | '.' | ',' | ':' | '/' | '*') {
                continue;
            }
            if matches!(next_ch, '.' | ',' | ':' | '/') {
                let after_next = if token_end + 1 < n {
                    chars[token_end + 1]
                } else {
                    ' '
                };
                if matches!(next_ch, ':' | '/') || after_next.is_ascii_digit() {
                    continue;
                }
            }

            let is_g_prefix = start >= 2
                && chars[start - 1] == '-'
                && matches!(chars[start - 2], 'G' | 'g')
                && (start == 2 || !chars[start - 3].is_alphanumeric());

            if prev_ch.is_alphabetic() || next_ch.is_alphabetic() {
                continue;
            }
            if prev_ch == '-' && !is_g_prefix {
                continue;
            }

            if raw_token.starts_with("0850")
                || raw_token.starts_with("0212")
                || raw_token.starts_with("0216")
                || raw_token.starts_with("0312")
                || raw_token.starts_with("0242")
                || raw_token.starts_with("05")
            {
                continue;
            }

            let before_win = tr_lower(&slice_chars(&chars, start.saturating_sub(32), start));
            let before_trimmed = before_win.trim();
            let before_tail18 = tail_chars(before_trimmed, 18);
            let before_tail24 = tail_chars(before_trimmed, 24);

            let after_win = tr_lower(&slice_chars(&chars, token_end, (token_end + 28).min(n)));
            let after_trimmed = after_win.trim();
            let after_head16 = head_chars(after_trimmed, 16);
            let after_head24 = head_chars(after_trimmed, 24);

            if BAD_BEFORE
                .iter()
                .any(|b| before_trimmed.ends_with(b) || before_tail18.contains(b))
            {
                continue;
            }
            if BAD_AFTER
                .iter()
                .any(|b| after_trimmed.starts_with(b) || after_head16.contains(b))
            {
                continue;
            }

            let near_kw = NEAR_POSITIVE
                .iter()
                .any(|k| before_tail24.contains(k) || after_head24.contains(k));

            if raw_token.len() == 4 {
                if let Ok(year) = raw_token.parse::<u32>() {
                    if (1990..=2035).contains(&year) && !near_kw {
                        continue;
                    }
                }
            }

            let mut score: i32 = match raw_token.len() {
                6 => 35,
                4 | 5 => 18,
                _ => 12,
            };

            if is_g_prefix {
                score += 50;
            }
            if NEAR_POSITIVE.iter().any(|k| before_tail24.contains(k)) {
                score += 45;
            }
            if NEAR_POSITIVE.iter().any(|k| after_head24.contains(k)) {
                score += 30;
            }
            if prev_ch == ':' || before_trimmed.ends_with(':') {
                score += 15;
            }

            candidates.push((score, raw_token));
        } else {
            i += 1;
        }
    }

    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
    candidates.into_iter().next().map(|(_, code)| code)
}
