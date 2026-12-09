//! shell 命令行切词。护栏用:宁可多切,不求与 sh 语义一致。

/// 按空白与 `; & | ( ) $ \` < >` 切词,去掉单双引号。
pub(crate) fn words(cmd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in cmd.chars() {
        match ch {
            '\'' | '"' => {}
            c if c.is_whitespace() || ";&|()$`<>".contains(c) => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 词的 basename(`/system/bin/rm` → `rm`)。
pub(crate) fn base(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bases(cmd: &str) -> Vec<String> {
        words(cmd).iter().map(|w| base(w).to_string()).collect()
    }

    #[test]
    fn separators_split_words() {
        for cmd in [
            "a && rm x",
            "a;rm x",
            "$(rm x)",
            "`rm x`",
            "a|rm x",
            "a\nrm x",
            "(rm x)",
        ] {
            assert!(bases(cmd).contains(&"rm".to_string()), "{cmd}");
        }
    }

    #[test]
    fn quotes_are_stripped_so_adb_quoted_args_match() {
        // 录到的 `adb uninstall`:cmd package 'uninstall' 'P'
        assert_eq!(
            words("cmd package 'uninstall' 'com.x'"),
            ["cmd", "package", "uninstall", "com.x"]
        );
        assert_eq!(words("\"rm\" x"), ["rm", "x"]);
    }

    #[test]
    fn basename_strips_directories() {
        assert_eq!(base("/system/bin/rm"), "rm");
        assert_eq!(base("rm"), "rm");
        assert_eq!(base("dir/"), "");
    }

    #[test]
    fn words_that_merely_contain_rm_are_not_rm() {
        for cmd in ["rmdir x", "rmx", "farm"] {
            assert!(!bases(cmd).contains(&"rm".to_string()), "{cmd}");
        }
    }
}
