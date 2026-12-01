use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use qrcode::render::unicode;
use qrcode::QrCode;

/// DJI simple XOR encryption algorithm
pub fn simple_encrypt(data: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; data.len()];
    let mut key: u8 = 0x07;
    for i in 0..data.len() {
        let r = data[i] ^ key;
        buf[i] = r;
        key = (key.wrapping_add(7)) ^ 178;
    }
    buf
}

/// Generates the official DJI RoboMaster Wi-Fi Station Mode QR payload string
pub fn build_dji_qr_string(ssid: &str, password: &str, app_id: &str, country_code: &str) -> String {
    let ssid_bytes = ssid.as_bytes();
    let pwd_bytes = password.as_bytes();
    let ssid_len = ssid_bytes.len();
    let pwd_len = pwd_bytes.len();

    let total_len = 2 + 8 + 2 + ssid_len + pwd_len;
    let mut buf = vec![0u8; total_len];

    // Byte 0: ssid_len (bits 0-5) | pwd_len low 2 bits (bits 6-7)
    buf[0] = (ssid_len as u8) | (((pwd_len as u8) & 0x03) << 6);
    // Byte 1: pwd_len remaining bits | has_bssid (bit 3 = 0)
    buf[1] = (pwd_len as u8) >> 2;

    // Bytes 2..10: App ID (8 bytes padded with 0)
    let appid_bytes = app_id.as_bytes();
    let appid_copy_len = appid_bytes.len().min(8);
    buf[2..2 + appid_copy_len].copy_from_slice(&appid_bytes[..appid_copy_len]);

    // Bytes 10..12: Country code (2 bytes, e.g. "KR" or "CN")
    let cc_bytes = country_code.as_bytes();
    let cc_copy_len = cc_bytes.len().min(2);
    buf[10..10 + cc_copy_len].copy_from_slice(&cc_bytes[..cc_copy_len]);

    // Bytes 12..12+ssid_len: SSID
    buf[12..12 + ssid_len].copy_from_slice(ssid_bytes);

    // Remaining bytes: Password
    buf[12 + ssid_len..12 + ssid_len + pwd_len].copy_from_slice(pwd_bytes);

    let encrypted = simple_encrypt(&buf);
    BASE64.encode(encrypted)
}

/// Renders a QR code to terminal Unicode text for quick scanning directly from screen
pub fn render_terminal_qr(payload: &str) -> Result<String, String> {
    let code = QrCode::new(payload.as_bytes()).map_err(|e| e.to_string())?;
    let image = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Dark)
        .light_color(unicode::Dense1x2::Light)
        .build();
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_qr_generation() {
        let payload = build_dji_qr_string("SchoolWiFi", "password123", "", "KR");
        assert!(!payload.is_empty());
        let terminal_art = render_terminal_qr(&payload);
        assert!(terminal_art.is_ok());
    }
}

