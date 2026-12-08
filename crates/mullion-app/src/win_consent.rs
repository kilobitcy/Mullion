//! Windows 连接的按节点确认记录(F402)。纯文本、每行一个节点标签(8 位十六进制),零 UI。

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

/// 记录文件名(位于配置目录下)。
pub const FILE: &str = "win-link-consent";

/// 首次开启前给用户看的风险说明。
pub const BODY: &str = "开启后,这个节点上的程序(包括 Claude Code)能以管理员身份在这台电脑上执行任意命令、截屏、读写文件,也能读出 Mullion 保存的全部密码和私钥。\n\n首次开启需要一次管理员授权(UAC),会安装并启动本机的 OpenSSH 服务。\n关闭、窗格断线或 Mullion 退出后连接即断开,断线后不会自动恢复,要用就得再开一次。\n已经发生的事(已读走的凭据、已执行的程序)无法撤销。";

/// 只收长度 8 且全为十六进制的行,转小写。
pub fn parse(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| l.len() == 8 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// 读失败(目录/文件不存在等)一律视为未确认。
pub fn has(dir: &Path, tag: &str) -> bool {
    std::fs::read_to_string(dir.join(FILE))
        .map(|t| parse(&t).contains(&tag.to_ascii_lowercase()))
        .unwrap_or(false)
}

/// 记下该节点已确认;幂等。
pub fn give(dir: &Path, tag: &str) -> io::Result<()> {
    let mut set = std::fs::read_to_string(dir.join(FILE))
        .map(|t| parse(&t))
        .unwrap_or_default();
    set.insert(tag.to_ascii_lowercase());
    let mut out = String::new();
    for t in &set {
        out.push_str(t);
        out.push('\n');
    }
    std::fs::write(dir.join(FILE), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_only_well_formed_tags() {
        let got: Vec<String> = parse("deadbeef\n\nzzzzzzzz\n0123456\nABCDEF01\n  cafe0123  \n")
            .into_iter()
            .collect();
        assert_eq!(got, ["abcdef01", "cafe0123", "deadbeef"]);
    }

    #[test]
    fn give_then_has_is_per_node_and_idempotent() {
        let d = tempfile::tempdir().unwrap();
        assert!(!has(d.path(), "aaaaaaaa"));
        give(d.path(), "AAAAAAAA").unwrap();
        assert!(has(d.path(), "aaaaaaaa"));
        assert!(has(d.path(), "AAAAAAAA"));
        assert!(!has(d.path(), "bbbbbbbb"));
        give(d.path(), "aaaaaaaa").unwrap();
        let text = std::fs::read_to_string(d.path().join(FILE)).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn a_missing_dir_or_file_is_not_consent() {
        let d = tempfile::tempdir().unwrap();
        assert!(!has(d.path(), "aaaaaaaa"));
        assert!(!has(&d.path().join("nope"), "aaaaaaaa"));
    }

    #[test]
    fn the_body_says_the_three_things_that_matter() {
        for k in ["管理员", "密码和私钥", "无法撤销", "不会自动恢复"] {
            assert!(BODY.contains(k), "缺少: {k}");
        }
    }
}
