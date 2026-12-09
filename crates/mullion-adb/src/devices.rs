//! 本机 adb server 的设备列表(`host:devices-l`)。纯解析,零 IO(ADR-014)。

/// 手机状态(图标与悬停文字用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceStatus {
    /// 至少一台 `device` 态;带型号(`model:` 字段,下划线换空格),无则序列号。
    Connected(String),
    /// 有设备但都未授权(手机上没点「允许 USB 调试」)。
    Unauthorized,
    /// 列表为空,或只有 offline/其它态。
    NoDevice,
}

/// 构造发给 adb server 的请求帧:4 位小写十六进制长度 + 正文。
pub fn host_request(body: &str) -> Vec<u8> {
    let mut v = format!("{:04x}", body.len()).into_bytes();
    v.extend_from_slice(body.as_bytes());
    v
}

/// 从 `OKAY` + 4 位长度 + 正文 的完整回包取正文。长度不够或不是 OKAY 返回 None。
pub fn body_of(reply: &[u8]) -> Option<&str> {
    let rest = reply.strip_prefix(b"OKAY")?;
    let len = usize::from_str_radix(std::str::from_utf8(rest.get(..4)?).ok()?, 16).ok()?;
    std::str::from_utf8(rest.get(4..4 + len)?).ok()
}

/// 解析 `devices-l` 正文;任一台可用即算已连接,取第一台可用的型号。
pub fn parse_devices(body: &str) -> DeviceStatus {
    let mut unauthorized = false;
    for line in body.lines() {
        let mut it = line.split_whitespace();
        let (Some(serial), Some(state)) = (it.next(), it.next()) else {
            continue;
        };
        match state {
            "device" => {
                let model = it
                    .find_map(|w| w.strip_prefix("model:"))
                    .map(|m| m.replace('_', " "))
                    .unwrap_or_else(|| serial.to_string());
                return DeviceStatus::Connected(model);
            }
            "unauthorized" => unauthorized = true,
            _ => {}
        }
    }
    if unauthorized {
        DeviceStatus::Unauthorized
    } else {
        DeviceStatus::NoDevice
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 2026-12-09 从本机 adb server 录到的整段回包(含 OKAY + 4 位长度),API 36 模拟器
    const RECORDED: &[u8] = b"OKAY0073emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:15\n";
    // 无设备时录到的回包:正文为空
    const RECORDED_EMPTY: &[u8] = b"OKAY0000";

    #[test]
    fn a_recorded_device_list_reads_as_connected_with_its_model() {
        let body = body_of(RECORDED).unwrap();
        assert_eq!(
            parse_devices(body),
            DeviceStatus::Connected("sdk gphone64 x86 64".into())
        );
    }
    #[test]
    fn a_recorded_empty_list_reads_as_no_device() {
        assert_eq!(
            parse_devices(body_of(RECORDED_EMPTY).unwrap()),
            DeviceStatus::NoDevice
        );
    }
    #[test]
    fn states_map_to_status() {
        assert_eq!(parse_devices(""), DeviceStatus::NoDevice);
        assert_eq!(
            parse_devices("X unauthorized usb:1 transport_id:2\n"),
            DeviceStatus::Unauthorized
        );
        assert_eq!(
            parse_devices("X offline transport_id:2\n"),
            DeviceStatus::NoDevice
        );
        assert_eq!(
            parse_devices("X device product:p model:ELS_AN00 device:d\n"),
            DeviceStatus::Connected("ELS AN00".into())
        );
        // 任一台可用即算已连接;取第一台可用的型号
        assert_eq!(
            parse_devices("A unauthorized\nB device model:M\n"),
            DeviceStatus::Connected("M".into())
        );
    }
    #[test]
    fn host_request_is_length_prefixed() {
        assert_eq!(
            host_request("host:devices-l"),
            b"000ehost:devices-l".to_vec()
        );
    }
    #[test]
    fn body_of_rejects_fail_and_short_input() {
        assert!(body_of(b"FAIL0003bad").is_none());
        assert!(body_of(b"OKAY00").is_none());
    }
}
