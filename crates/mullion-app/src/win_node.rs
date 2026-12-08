//! F402 §2 第 7 步:节点侧装配脚本生成器。纯函数,零 IO。
//!
//! 产出一段幂等 sh(经 exec 在节点上以 `bash -c <单引号转义后的脚本>` 跑):安装 `~/.local/bin/win`、写
//! `~/.ssh/mullion-win.config` 与 `~/.ssh/known_hosts_mullion_win`。写文件一律同目录临时文件
//! + `mv -f`;目标是符号链接时写到链接指向处(用户可能把 dotfiles 链到别处管理)。
//!
//! 配置里的路径用脚本运行时的 `$HOME` 展开成绝对路径,而不写 `~`:实测 OpenSSH 9.6 对
//! `IdentityFile`/`UserKnownHostsFile` 的 `~` 按 passwd 家目录展开、不看 `$HOME`;脚本写文件
//! 用的却是 `$HOME`。两者不一致时 `~` 会指到别处,写绝对路径则配置永远指向刚写下的文件。
//!
//! 所有嵌入值先经校验(用户名/公钥字符集不含单引号与换行),再以单引号字面量写进 sh。

use crate::win_link::{
    host_pub_fp, validate_pubkey, validate_win_user, PubKeyError, HOST_PUB_FP_HEADER,
};

/// 节点上 `win` 读的独立配置(相对 `$HOME`)。
pub const CFG_REL: &str = ".ssh/mullion-win.config";
/// 只给 `Host win` 用的 known_hosts(相对 `$HOME`)。
pub const KNOWN_REL: &str = ".ssh/known_hosts_mullion_win";
/// `win` 工具安装位置(相对 `$HOME`)。
pub const WIN_REL: &str = ".local/bin/win";
/// 节点私钥(C2 单独生成;本脚本只引用、不创建)。
pub(crate) const KEY_REL: &str = ".ssh/mullion-win_ed25519";
/// 写 `win` 的 heredoc 分隔符;`win_tool` 里出现它就会提前截断,生成时拒绝。
const WIN_EOF: &str = "MULLION_WIN_EOF";
/// known_hosts 与配置 `HostKeyAlias` 共用的主机名。
const HOST_ALIAS: &str = "mullion-win";

#[derive(Debug, Clone, Copy)]
pub struct NodeInstall<'a> {
    /// 节点上隧道实际侦听端口(§2 第 6 步的结果)。
    pub port: u16,
    /// Windows 用户名(可含空格)。
    pub win_user: &'a str,
    /// Windows 主机公钥 `ssh-ed25519 <base64>`。
    pub host_pub: &'a str,
    /// `scripts/win-exec/win` 全文。
    pub win_tool: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    BadPort,
    BadWinUser,
    BadHostPub(PubKeyError),
    /// `win_tool` 为空、不以换行结尾、含 NUL 或含 heredoc 分隔符。
    BadWinTool,
}

/// 单引号字面量。调用方传入的都是已校验值;这里再拒一次引号/控制字符作防御纵深。
fn sq(s: &str) -> Result<String, InstallError> {
    if s.contains('\'') || s.chars().any(char::is_control) {
        return Err(InstallError::BadWinUser);
    }
    Ok(format!("'{s}'"))
}

/// 生成节点装配 sh。任一值不合格 → Err,不产出脚本。
pub fn install_script(n: &NodeInstall) -> Result<String, InstallError> {
    if n.port == 0 {
        return Err(InstallError::BadPort);
    }
    let user = validate_win_user(n.win_user).map_err(|_| InstallError::BadWinUser)?;
    // 只收规整形态 `ssh-ed25519 <base64>`:validate_pubkey 会 trim 首尾、丢第三段注释,
    // 规整前后不等即视为多段/带换行,拒掉而不是替调用方「修好」
    let host_pub = validate_pubkey(n.host_pub).map_err(InstallError::BadHostPub)?;
    if host_pub != n.host_pub {
        return Err(InstallError::BadHostPub(PubKeyError::NotEd25519));
    }
    let tool = n.win_tool;
    if tool.is_empty() || !tool.ends_with('\n') || tool.contains('\0') || tool.contains(WIN_EOF) {
        return Err(InstallError::BadWinTool);
    }

    let fp_line = sq(&format!("{HOST_PUB_FP_HEADER}{}", host_pub_fp(&host_pub)))?;
    let user_line = sq(&format!("  User \"{user}\""))?;
    let known_line = sq(&format!("{HOST_ALIAS} {host_pub}"))?;
    let port = n.port;

    Ok(format!(
        r#"set -eu
umask 077
case "$HOME" in /*) ;; *) echo 'ERR:home' >&2; exit 3 ;; esac
# 路径要原样进 ssh 配置的双引号里:拒掉引号、% 记号、控制字符等
case "$HOME" in *[!A-Za-z0-9._/@+\ -]*) echo 'ERR:home' >&2; exit 3 ;; esac
mkdir -p "$HOME/.ssh" "$HOME/.local/bin"
chmod 700 "$HOME/.ssh"
real() {{ if [ -L "$1" ]; then readlink -f -- "$1"; else printf '%s\n' "$1"; fi; }}

dst=$(real "$HOME/{WIN_REL}")
tmp="$dst.mullion-tmp.$$"
cat > "$tmp" <<'{WIN_EOF}'
{tool}{WIN_EOF}
chmod 755 "$tmp"
mv -f -- "$tmp" "$dst"

dst=$(real "$HOME/{CFG_REL}")
tmp="$dst.mullion-tmp.$$"
{{
printf '%s\n' {fp_line} 'Host win' '  HostName 127.0.0.1' '  Port {port}' {user_line}
printf '  IdentityFile "%s/{KEY_REL}"\n' "$HOME"
printf '%s\n' '  IdentitiesOnly yes' '  HostKeyAlias {HOST_ALIAS}'
printf '  UserKnownHostsFile "%s/{KNOWN_REL}"\n' "$HOME"
printf '%s\n' '  StrictHostKeyChecking yes' '  BatchMode yes'
}} > "$tmp"
chmod 600 "$tmp"
mv -f -- "$tmp" "$dst"

dst=$(real "$HOME/{KNOWN_REL}")
tmp="$dst.mullion-tmp.$$"
printf '%s\n' {known_line} > "$tmp"
chmod 600 "$tmp"
mv -f -- "$tmp" "$dst"

case ":${{PATH:-}}:" in *":$HOME/.local/bin:"*) ;; *) echo 'NOTE:path' ;; esac
"#
    ))
}
