//! 内嵌 Windows 侧脚本与辅助件(F402)。内容随 exe 发布,节点侧装配时由生成器落盘。

pub const SETUP_PS1: &str = include_str!("../../../scripts/win-exec/win-setup.ps1");
pub const TEARDOWN_PS1: &str = include_str!("../../../scripts/win-exec/win-teardown.ps1");
pub const DESKTOP_PS1: &str = include_str!("../../../scripts/win-exec/desktop.ps1");
pub const MULLION_WIN_CS: &str = include_str!("../../../scripts/win-exec/MullionWin.cs");
pub const WIN_TOOL: &str = include_str!("../../../scripts/win-exec/win");

/// 两段内容的哈希。以 NUL 分隔,避免 ("ab","c") 与 ("a","bc") 拼接后相同。
fn hash_of(a: &str, b: &str) -> String {
    let joined = format!("{a}\0{b}");
    format!("{:016x}", mullion_store::tunnel::fnv1a64(&joined))
}

/// 辅助件(desktop.ps1 + MullionWin.cs)的内容哈希,16 位小写十六进制。
pub fn helper_hash() -> String {
    hash_of(DESKTOP_PS1, MULLION_WIN_CS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win_link::{elevated_script, encoded_command, SetupParams};

    #[test]
    fn assets_are_present_and_well_formed() {
        for (n, s) in [
            ("SETUP_PS1", SETUP_PS1),
            ("TEARDOWN_PS1", TEARDOWN_PS1),
            ("DESKTOP_PS1", DESKTOP_PS1),
            ("MULLION_WIN_CS", MULLION_WIN_CS),
            ("WIN_TOOL", WIN_TOOL),
        ] {
            assert!(!s.is_empty(), "{n} 为空");
        }
        assert!(WIN_TOOL.starts_with("#!/usr/bin/env bash"));
        assert!(SETUP_PS1.starts_with('\u{feff}'));
        assert!(TEARDOWN_PS1.starts_with('\u{feff}'));
    }

    #[test]
    fn setup_script_fits_the_command_line_limit() {
        let p = SetupParams {
            pubkey:
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D"
                    .into(),
            node_tag: "0123abcd".into(),
            grant_sid: "S-1-5-21-1-2-3-1001".into(),
            authorize_only: false,
        };
        let script = elevated_script(&p, SETUP_PS1).expect("参数合法");
        let enc = encoded_command(&script).expect("编码后超过 30_000 上限");
        assert!(
            enc.len() < 28_000,
            "SETUP_PS1 编码后长度 {} 已逼近命令行上限",
            enc.len()
        );
    }

    #[test]
    fn helper_hash_is_stable_16_hex() {
        let h = helper_hash();
        assert_eq!(h, helper_hash());
        assert_eq!(h.len(), 16);
        assert!(h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn hash_is_sensitive_to_content_order_and_boundary() {
        let base = hash_of("abc", "def");
        assert_ne!(base, hash_of("abd", "def"), "第一段改一字节");
        assert_ne!(base, hash_of("abc", "deg"), "第二段改一字节");
        assert_ne!(base, hash_of("def", "abc"), "交换顺序");
        assert_ne!(hash_of("ab", "c"), hash_of("a", "bc"), "拼接歧义");
    }
}
