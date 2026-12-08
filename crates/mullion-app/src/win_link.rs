//! F402:一键开启 Windows 连接的纯判据与状态机。零 IO、零 async、零 UI 类型,可无头单测。
//! 设计:`docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md`。

use mullion_store::tunnel::fnv1a64;

/// 节点键:`user@host:port`,host 小写。取 pane 连接的**最终一跳**(跳板链不参与:
/// 直连与经代理到达同一台机器必须是同一个键)。
pub fn node_key(user: &str, host: &str, port: u16) -> String {
    format!(
        "{}@{}:{}",
        user.trim(),
        host.trim().to_ascii_lowercase(),
        port
    )
}

/// 写进 Windows 授权文件的每节点标记后缀:`mullion-win:<8 位十六进制>`。
pub fn node_tag(node_key: &str) -> String {
    format!("{:08x}", fnv1a64(node_key) & 0xffff_ffff)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PubKeyError {
    Empty,
    /// 含控制字符/引号/`$`/反引号 —— 这些会让它在提权命令行里变成注入。
    ForbiddenChar(char),
    NotEd25519,
}

/// 校验节点公钥并规整成 `ssh-ed25519 <base64>`(丢掉注释字段)。
/// 它要进**提权**命令行,所以只收 ed25519、只收 base64 字符集,宁可误拒。
pub fn validate_pubkey(line: &str) -> Result<String, PubKeyError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(PubKeyError::Empty);
    }
    if let Some(c) = line
        .chars()
        .find(|c| c.is_control() || matches!(c, '\'' | '"' | '`' | '$' | ';' | '&' | '|'))
    {
        return Err(PubKeyError::ForbiddenChar(c));
    }
    let mut it = line.split_whitespace();
    let (Some(kind), Some(body)) = (it.next(), it.next()) else {
        return Err(PubKeyError::NotEd25519);
    };
    // ed25519 公钥的 blob 固定 51 字节 → base64 68 字符,且恒以此前缀开头
    let ok = kind == "ssh-ed25519"
        && body.len() == 68
        && body.starts_with("AAAAC3NzaC1lZDI1NTE5AAAA")
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !ok {
        return Err(PubKeyError::NotEd25519);
    }
    Ok(format!("{kind} {body}"))
}

/// 开启流程最后一步(节点上跑 `win run 'Write-Output ok'`)的结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfCheck {
    Ok,
    /// sshd 还没开始监听:稍后重试。
    NotListening,
    /// 本节点公钥没登记到 Windows:走 `-AuthorizeOnly` 再试一次。
    KeyNotAuthorized,
    HostKeyMismatch,
    Other(String),
}

pub fn classify_selfcheck(exit_code: i32, stdout: &str, stderr: &str) -> SelfCheck {
    if exit_code == 0 && stdout.trim() == "ok" {
        return SelfCheck::Ok;
    }
    if stderr.contains("Permission denied") {
        return SelfCheck::KeyNotAuthorized;
    }
    if stderr.contains("Host key verification failed")
        || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
    {
        return SelfCheck::HostKeyMismatch;
    }
    if stderr.contains("Connection refused")
        || stderr.contains("Connection reset")
        || stderr.contains("closed by remote host")
        || stderr.contains("kex_exchange_identification")
    {
        return SelfCheck::NotListening;
    }
    let tail: String = {
        let s = stderr.trim();
        let skip = s.chars().count().saturating_sub(300);
        s.chars().skip(skip).collect()
    };
    SelfCheck::Other(if tail.is_empty() {
        format!("退出码 {exit_code},无输出")
    } else {
        tail
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINi4txAl0f2kFdzZnSvbedotWCWagfp1ALA4VoE0Uwju";

    #[test]
    fn direct_and_proxied_dials_to_the_same_machine_share_one_key() {
        assert_eq!(
            node_key("ubuntu", "Host.EXAMPLE.com ", 22),
            "ubuntu@host.example.com:22"
        );
        assert_ne!(node_key("ubuntu", "h", 22), node_key("root", "h", 22));
        assert_ne!(node_key("ubuntu", "h", 22), node_key("ubuntu", "h", 2222));
    }

    #[test]
    fn the_node_tag_is_8_hex_chars_and_stable() {
        let t = node_tag("ubuntu@192.168.1.77:22");
        assert_eq!(t, "f9775c86"); // = fnv1a64 低 32 位,钉死
        assert_eq!(t.len(), 8);
    }

    #[test]
    fn a_plain_ed25519_key_passes_and_drops_its_comment() {
        assert_eq!(
            validate_pubkey(&format!("{GOOD} mullion-win\n")).unwrap(),
            GOOD
        );
        assert_eq!(validate_pubkey(GOOD).unwrap(), GOOD);
    }

    #[test]
    fn anything_that_could_break_out_of_the_elevated_command_line_is_refused() {
        for bad in [
            format!("{GOOD}' ; calc ; '"),
            format!("{GOOD}\" -Command x"),
            format!("{GOOD} a`b"),
            format!("{GOOD} $(x)"),
            format!("{GOOD}\nssh-ed25519 AAAA"),
            format!("{GOOD} a|b"),
            format!("{GOOD} a&b"),
        ] {
            assert!(
                matches!(validate_pubkey(&bad), Err(PubKeyError::ForbiddenChar(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn only_a_well_formed_ed25519_key_is_accepted() {
        assert_eq!(validate_pubkey("  "), Err(PubKeyError::Empty));
        assert_eq!(
            validate_pubkey("ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC"),
            Err(PubKeyError::NotEd25519)
        );
        // 长度不对
        assert_eq!(
            validate_pubkey("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIabc"),
            Err(PubKeyError::NotEd25519)
        );
        // 只有一段
        assert_eq!(validate_pubkey("ssh-ed25519"), Err(PubKeyError::NotEd25519));
    }

    #[test]
    fn selfcheck_is_ok_only_with_exit_zero_and_exactly_ok() {
        assert_eq!(classify_selfcheck(0, "ok\r\n", ""), SelfCheck::Ok);
        assert!(matches!(
            classify_selfcheck(0, "okay", ""),
            SelfCheck::Other(_)
        ));
        assert!(matches!(
            classify_selfcheck(1, "ok", ""),
            SelfCheck::Other(_)
        ));
    }

    #[test]
    fn selfcheck_separates_the_failures_that_need_different_actions() {
        assert_eq!(
            classify_selfcheck(
                255,
                "",
                "ssh: connect to host 127.0.0.1 port 2222: Connection refused"
            ),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "chenyu@127.0.0.1: Permission denied (publickey)."),
            SelfCheck::KeyNotAuthorized
        );
        assert_eq!(
            classify_selfcheck(255, "", "Host key verification failed."),
            SelfCheck::HostKeyMismatch
        );
        // sshd 刚起、监听未就绪时的真实表现之一:应重试而不是报失败
        assert_eq!(
            classify_selfcheck(255, "", "Connection closed by remote host"),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "something unexpected"),
            SelfCheck::Other("something unexpected".into())
        );
    }
}
