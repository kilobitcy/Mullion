//! F402 C2:节点侧 exec 薄壳。命令串与输出解析是纯函数(可测);`async fn` 只做
//! 「exec_with_timeout → 套解析」。命令串里不拼任何用户可控字符串(端口是 `u16`)。
//!
//! 禁止在 `exec_with_timeout` 外再套 `tokio::time::timeout`(会泄漏 channel);
//! `exit_status == None` 一律算失败。

use std::sync::Arc;
use std::time::Duration;

use mullion_ssh::exec::{exec_with_timeout, shell_quote, ExecOutcome};
use mullion_ssh::session::SshConnection;

use crate::win_link::{parse_existing_cfg, validate_pubkey, ExistingCfg, SelfCheck};
use crate::win_node::{install_script, NodeInstall, CFG_REL, KEY_REL, WIN_REL};
use crate::win_open::NodeCfg;

const GEN_KEY_TIMEOUT: Duration = Duration::from_secs(20);
const READ_CFG_TIMEOUT: Duration = Duration::from_secs(10);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(30);
const SELFCHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// 生成(已有则复用)节点专用 ed25519 密钥并打印公钥。
pub fn node_key_command() -> Vec<u8> {
    format!(
        "umask 077; mkdir -p \"$HOME/.ssh\"; [ -f \"$HOME/{KEY_REL}\" ] || ssh-keygen -q -t ed25519 -N '' -C mullion-win -f \"$HOME/{KEY_REL}\" </dev/null; cat \"$HOME/{KEY_REL}.pub\""
    )
    .into_bytes()
}

/// 读现有配置;文件不存在也算成功(输出空)。
pub fn read_cfg_command() -> Vec<u8> {
    format!("cat \"$HOME/{CFG_REL}\" 2>/dev/null; true").into_bytes()
}

pub fn parse_cfg(text: &str) -> Option<ExistingCfg> {
    parse_existing_cfg(text)
}

/// 探节点本机回环端口是否有人在听。
pub fn listen_command(port: u16) -> Vec<u8> {
    format!(
        "timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}' >/dev/null 2>&1 && echo yes || echo no"
    )
    .into_bytes()
}

pub fn parse_listen(stdout: &str) -> bool {
    stdout.trim() == "yes"
}

/// 绝对路径,不依赖非交互 shell 的 PATH。
pub fn selfcheck_command() -> Vec<u8> {
    format!("\"$HOME/{WIN_REL}\" run 'Write-Output ok'").into_bytes()
}

/// 远端输出转文本:合法 UTF-8 原样用,否则按 GBK 解。中文 Windows 上 sshd/cmd/PowerShell
/// 自己吐的报错是 GBK,`from_utf8_lossy` 会把它变成一串 `�` —— 用户看不出真正的错因。
pub fn decode_remote(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    }
}

pub fn classify_exec(out: &ExecOutcome) -> SelfCheck {
    match out.exit_status {
        None => SelfCheck::Other("远端没有返回退出码".to_string()),
        Some(code) => crate::win_link::classify_selfcheck(
            code as i32,
            &String::from_utf8_lossy(&out.stdout),
            &decode_remote(&out.stderr),
        ),
    }
}

fn stderr_tail(out: &ExecOutcome) -> String {
    let s = decode_remote(&out.stderr);
    let s = s.trim();
    let skip = s.chars().count().saturating_sub(300);
    s.chars().skip(skip).collect()
}

/// 非 0 / 无退出码 → Err(stderr 末 300 字)。
fn require_success(out: &ExecOutcome) -> Result<(), String> {
    if out.succeeded() {
        return Ok(());
    }
    let tail = stderr_tail(out);
    Err(match (out.exit_status, tail.is_empty()) {
        (None, _) => "远端没有返回退出码".to_string(),
        (Some(c), true) => format!("退出码 {c},无输出"),
        (Some(_), false) => tail,
    })
}

pub async fn gen_node_key(conn: &Arc<SshConnection>) -> Result<String, String> {
    let out = exec_with_timeout(conn, node_key_command(), GEN_KEY_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    require_success(&out)?;
    validate_pubkey(&String::from_utf8_lossy(&out.stdout))
        .map_err(|e| format!("节点公钥无效:{e:?}"))
}

/// 先读配置;有现有配置才对它记录的端口探听,无配置不发第二条。
pub async fn read_node_cfg(conn: &Arc<SshConnection>) -> Result<NodeCfg, String> {
    let out = exec_with_timeout(conn, read_cfg_command(), READ_CFG_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    require_success(&out)?;
    let existing = parse_cfg(&String::from_utf8_lossy(&out.stdout));
    let Some(cfg) = existing else {
        return Ok(NodeCfg {
            existing: None,
            listening: false,
        });
    };
    let probe = exec_with_timeout(conn, listen_command(cfg.port), READ_CFG_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let listening = probe.succeeded() && parse_listen(&String::from_utf8_lossy(&probe.stdout));
    Ok(NodeCfg {
        existing: Some(cfg),
        listening,
    })
}

pub async fn install(conn: &Arc<SshConnection>, n: &NodeInstall<'_>) -> Result<(), String> {
    let script = install_script(n).map_err(|e| format!("装配脚本生成失败:{e:?}"))?;
    let mut cmd = b"bash -c ".to_vec();
    cmd.extend(shell_quote(script.as_bytes()));
    let out = exec_with_timeout(conn, cmd, INSTALL_TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    require_success(&out)
}

pub async fn selfcheck(conn: &Arc<SshConnection>) -> SelfCheck {
    match exec_with_timeout(conn, selfcheck_command(), SELFCHECK_TIMEOUT).await {
        Ok(out) => classify_exec(&out),
        Err(e) => SelfCheck::Other(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gbk_stderr_from_chinese_windows_is_readable_not_replacement_chars() {
        // "拒绝访问" 的 GBK 字节
        let gbk = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA];
        assert_eq!(super::decode_remote(&gbk), "拒绝访问");
        assert_eq!(super::decode_remote("ok 中文".as_bytes()), "ok 中文");
    }

    use super::*;

    fn s(v: Vec<u8>) -> String {
        String::from_utf8(v).unwrap()
    }

    fn outcome(code: Option<u32>, out: &str, err: &str) -> ExecOutcome {
        ExecOutcome {
            exit_status: code,
            stdout: out.as_bytes().to_vec(),
            stderr: err.as_bytes().to_vec(),
        }
    }

    #[test]
    fn node_key_command_uses_the_shared_key_path_and_no_passphrase() {
        let c = s(node_key_command());
        assert!(c.contains("ed25519.pub"));
        assert!(c.contains("-N ''"));
        assert!(c.contains(KEY_REL), "口径须与 win_node::KEY_REL 一致");
    }

    #[test]
    fn read_cfg_command_succeeds_when_the_file_is_missing() {
        let c = s(read_cfg_command());
        assert!(c.contains(CFG_REL));
        assert!(c.ends_with("; true"));
    }

    #[test]
    fn parse_cfg_handles_empty_missing_fp_and_complete() {
        assert_eq!(parse_cfg(""), None);
        assert_eq!(parse_cfg("Host win\n  Port 2222\n"), None);
        let fp = "A".repeat(crate::win_link::HOST_PUB_FP_LEN);
        let full = format!(
            "{}{fp}\nHost win\n  Port 2222\n",
            crate::win_link::HOST_PUB_FP_HEADER
        );
        let got = parse_cfg(&full).unwrap();
        assert_eq!(got.port, 2222);
        assert_eq!(got.host_pub_fp, fp);
    }

    #[test]
    fn listen_command_embeds_only_the_numeric_port() {
        let c = s(listen_command(2222));
        assert!(c.contains("/dev/tcp/127.0.0.1/2222'"));
        assert!(c.contains("echo yes || echo no"));
    }

    #[test]
    fn parse_listen_is_strict() {
        assert!(parse_listen("yes\n"));
        assert!(!parse_listen("no\n"));
        assert!(!parse_listen(""));
        assert!(!parse_listen("yes please"));
    }

    #[test]
    fn selfcheck_command_uses_the_absolute_win_path() {
        let c = s(selfcheck_command());
        assert!(c.starts_with(&format!("\"$HOME/{WIN_REL}\"")));
        assert!(c.contains("Write-Output ok"));
    }

    #[test]
    fn classify_exec_treats_a_missing_exit_status_as_failure() {
        // 即便 stdout 恰好是 ok,没有退出码也不算成功
        assert_eq!(
            classify_exec(&outcome(None, "ok\n", "")),
            SelfCheck::Other("远端没有返回退出码".to_string())
        );
    }

    #[test]
    fn classify_exec_delegates_to_classify_selfcheck() {
        assert_eq!(classify_exec(&outcome(Some(0), "ok\n", "")), SelfCheck::Ok);
        assert_eq!(
            classify_exec(&outcome(Some(255), "", "ssh: Connection refused")),
            SelfCheck::NotListening
        );
    }

    #[test]
    fn require_success_rejects_nonzero_and_missing_status() {
        assert!(require_success(&outcome(Some(0), "", "")).is_ok());
        assert_eq!(
            require_success(&outcome(Some(3), "", "ERR:home\n")),
            Err("ERR:home".into())
        );
        assert!(require_success(&outcome(None, "", "")).is_err());
    }
}
