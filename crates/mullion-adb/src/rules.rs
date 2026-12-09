//! 规则表。写死、常量,每行一个 fixture(ADR-014 后果 5)。
//! **护栏,不是安全边界**:文本判定挡不住 `sh -c`、变量拼接、先 push 脚本再执行。

use crate::request::Request;
use crate::words::{base, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Deny,
    Ask,
}

pub struct Rule {
    /// 稳定 id:FAIL 文本、日志、「同类都允许」的键。
    pub id: &'static str,
    pub class: Class,
    /// 给用户看的一句话(询问弹窗、隧道表单的规则说明)。只用 GBK 内字符(T9)。
    pub what: &'static str,
    pub(crate) hit: fn(&Request) -> bool,
}

// 手写而非 derive:fn 指针比较不可靠(clippy `unpredictable_function_pointer_comparisons`),
// 规则以 id 为身份。
impl PartialEq for Rule {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}
impl Eq for Rule {}
impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rule")
            .field("id", &self.id)
            .field("class", &self.class)
            .finish()
    }
}

/// 顺序即优先级:拒绝在前;同为询问时取表中靠前者。
fn cmd_words(req: &Request) -> Option<Vec<String>> {
    match req {
        Request::Command { line } => Some(words(line)),
        _ => None,
    }
}

fn any_base(req: &Request, pred: impl Fn(&str) -> bool) -> bool {
    cmd_words(req).is_some_and(|ws| ws.iter().any(|w| pred(base(w))))
}

/// 相邻两词 `(pm|package) <verb>`,前一词按 basename(`/system/bin/pm`)。
fn package_verb(req: &Request, verb: &str) -> bool {
    cmd_words(req).is_some_and(|ws| {
        ws.windows(2)
            .any(|p| matches!(base(&p[0]), "pm" | "package") && p[1] == verb)
    })
}

const SHELLS: &[&str] = &["sh", "su", "bash", "mksh", "ash", "dash", "zsh"];

/// 命令为空,或命令本身是一个 shell 解释器(可经 toybox/busybox)且没有 `-c` 内联命令:
/// 之后经 stdin 喂进去的命令都不再经过过滤。
fn opens_a_shell(req: &Request) -> bool {
    let Some(ws) = cmd_words(req) else {
        return false;
    };
    let mut it = ws.iter().map(|w| base(w));
    let first = match it.next() {
        None => return true,
        Some("toybox" | "busybox") => it.next().unwrap_or(""),
        Some(b) => b,
    };
    SHELLS.contains(&first) && !ws.iter().any(|w| w == "-c")
}

fn service_starts(req: &Request, prefixes: &[&str]) -> bool {
    matches!(req, Request::Service { body } if prefixes.iter().any(|p| body.starts_with(p)))
}

fn host_rest(req: &Request) -> Option<&str> {
    match req {
        Request::Host { rest } => Some(rest),
        _ => None,
    }
}

pub static RULES: &[Rule] = &[
    Rule {
        id: "rm",
        class: Class::Deny,
        what: "删除文件(rm)",
        hit: |r| any_base(r, |w| w == "rm"),
    },
    Rule {
        id: "kill-server",
        class: Class::Deny,
        what: "关闭本机 adb 服务",
        hit: |r| host_rest(r).is_some_and(|s| s == "kill" || s.ends_with(":kill")),
    },
    Rule {
        id: "interactive-shell",
        class: Class::Ask,
        what: "打开 shell 而不带内联命令(之后输入的命令不再经过过滤)",
        hit: opens_a_shell,
    },
    Rule {
        id: "uninstall",
        class: Class::Ask,
        what: "卸载应用",
        hit: |r| package_verb(r, "uninstall"),
    },
    Rule {
        id: "clear-data",
        class: Class::Ask,
        what: "清除应用数据",
        hit: |r| package_verb(r, "clear"),
    },
    Rule {
        id: "power",
        class: Class::Ask,
        what: "重启或关机",
        hit: |r| {
            service_starts(r, &["reboot:"])
                || any_base(r, |w| w == "reboot")
                || cmd_words(r).is_some_and(|ws| {
                    ws.windows(3)
                        .any(|t| base(&t[0]) == "svc" && t[1] == "power" && t[2] == "shutdown")
                })
        },
    },
    Rule {
        id: "wipe",
        class: Class::Ask,
        what: "清除数据、格式化或刷机",
        hit: |r| {
            service_starts(r, &["sideload:", "sideload-host:"])
                || cmd_words(r).is_some_and(|ws| {
                    ws.iter().any(|w| {
                        let b = base(w);
                        w == "wipe"
                            || w == "recovery"
                            || w.contains("MASTER_CLEAR")
                            || b == "dd"
                            || b.starts_with("mkfs")
                    }) || (ws.iter().any(|w| base(w) == "find")
                        && ws.iter().any(|w| w == "-delete"))
                })
        },
    },
    Rule {
        id: "transport-mode",
        class: Class::Ask,
        what: "切换连接方式或权限(tcpip/usb/root/remount)",
        hit: |r| {
            service_starts(r, &["tcpip:", "usb:", "root:", "unroot:", "remount:"])
                || any_base(r, |w| w == "remount")
        },
    },
    Rule {
        id: "port-forward",
        class: Class::Ask,
        what: "建立端口转发(forward/reverse)",
        hit: |r| {
            host_rest(r).is_some_and(|s| s.starts_with("forward:") || s.contains(":forward:"))
                || service_starts(r, &["reverse:forward:"])
        },
    },
    Rule {
        id: "backup",
        class: Class::Ask,
        what: "整机备份或恢复",
        hit: |r| service_starts(r, &["backup:", "restore:"]),
    },
];

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Judgement {
    Allow,
    Hit(&'static Rule),
}

pub(crate) fn judge(req: &Request) -> Judgement {
    match first_hit(RULES, req) {
        Some(r) => Judgement::Hit(r),
        None => Judgement::Allow,
    }
}

/// 按表序找第一条命中的规则。切片参数是给反向确认测试传「去掉一条」的表用的。
pub(crate) fn first_hit<'r>(rules: &'r [Rule], req: &Request) -> Option<&'r Rule> {
    if matches!(req, Request::SelectDevice) {
        return None;
    }
    rules.iter().find(|r| (r.hit)(req))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::classify;

    fn id(body: &str) -> Option<&'static str> {
        match judge(&classify(body)) {
            Judgement::Allow => None,
            Judgement::Hit(r) => Some(r.id),
        }
    }

    #[test]
    fn rule_ids_are_unique_and_deny_rules_come_first() {
        let ids: Vec<_> = RULES.iter().map(|r| r.id).collect();
        let mut dedup = ids.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(ids.len(), dedup.len(), "{ids:?}");
        let first_ask = RULES.iter().position(|r| r.class == Class::Ask).unwrap();
        assert!(RULES[first_ask..].iter().all(|r| r.class == Class::Ask));
        assert_eq!(ids.len(), 10);
    }

    #[test]
    fn rm_is_denied_in_every_spelling_the_design_lists() {
        for cmd in [
            "a && rm x",
            "a;rm x",
            "$(rm x)",
            "/system/bin/rm x",
            "toybox rm x",
            "busybox rm x",
            // 护栏宁可多拦:词是 rm 但没在执行它,也拦(设计已写明取舍)
            "echo rm",
            "ls /data/rm",
        ] {
            assert_eq!(id(&format!("shell,v2,raw:{cmd}")), Some("rm"), "{cmd}");
        }
        for cmd in ["rmdir x", "rmx x", "ls"] {
            assert_eq!(id(&format!("shell,v2,raw:{cmd}")), None, "{cmd}");
        }
    }

    #[test]
    fn rm_beats_an_ask_rule_in_the_same_command() {
        assert_eq!(id("shell:reboot; rm x"), Some("rm"));
    }

    #[test]
    fn kill_server_is_denied_but_version_passes() {
        assert_eq!(id("host:kill"), Some("kill-server"));
        assert_eq!(id("host:version"), None);
        assert_eq!(id("host:killforward:tcp:1"), None);
    }

    #[test]
    fn shell_without_a_command_asks() {
        assert_eq!(id("shell,v2,TERM=x,pty:"), Some("interactive-shell"));
        assert_eq!(id("shell,v2,TERM=x,raw:"), Some("interactive-shell"));
        assert_eq!(id("shell:"), Some("interactive-shell"));
        assert_eq!(id("shell:  "), Some("interactive-shell"));
        assert_eq!(id("shell,v2,TERM=x,pty:true"), None);
    }

    /// 复核发现:`echo 'rm x' | adb shell sh` 的命令非空,原先放行,stdin 里的命令不经过滤。
    /// 命令本身就是一个 shell 解释器(且没有 `-c` 给出内联命令)时,与交互式 shell 同险。
    #[test]
    fn a_bare_shell_interpreter_as_the_command_asks_like_an_interactive_shell() {
        for cmd in [
            "sh",
            "su",
            "/system/bin/sh",
            "bash",
            "mksh",
            "sh -s",
            "su root",
            "toybox sh",
            "busybox sh",
        ] {
            assert_eq!(
                id(&format!("shell,v2,raw:{cmd}")),
                Some("interactive-shell"),
                "{cmd}"
            );
            assert_eq!(
                id(&format!("exec:{cmd}")),
                Some("interactive-shell"),
                "{cmd}"
            );
        }
        for cmd in [
            "sh -c ls",
            "su -c 'ls /data'",
            "ls",
            "toybox ls",
            "shasum x",
        ] {
            assert_eq!(id(&format!("shell:{cmd}")), None, "{cmd}");
        }
    }

    /// 复核发现:`pm`/`svc` 带目录前缀时原先漏判。
    #[test]
    fn package_and_svc_commands_match_by_basename() {
        assert_eq!(id("shell:/system/bin/pm uninstall p"), Some("uninstall"));
        assert_eq!(id("shell:/system/bin/pm clear p"), Some("clear-data"));
        assert_eq!(id("shell:/system/bin/svc power shutdown"), Some("power"));
    }

    #[test]
    fn uninstall_and_clear_by_pm_cmd_and_abb() {
        assert_eq!(id("shell:pm uninstall p"), Some("uninstall"));
        assert_eq!(id("shell:cmd package 'uninstall' 'p'"), Some("uninstall"));
        assert_eq!(id("abb_exec:package\0uninstall\0p"), Some("uninstall"));
        assert_eq!(id("shell:pm clear p"), Some("clear-data"));
        assert_eq!(id("abb_exec:package\0clear\0p"), Some("clear-data"));
        assert_eq!(id("abb_exec:package\0install\0-S\x001"), None);
        assert_eq!(id("shell:pm list packages"), None);
    }

    #[test]
    fn power() {
        for b in [
            "reboot:",
            "reboot:recovery",
            "shell:reboot",
            "shell:svc power shutdown",
        ] {
            assert_eq!(id(b), Some("power"), "{b}");
        }
        assert_eq!(id("shell:svc power stayon true"), None);
    }

    #[test]
    fn wipe() {
        for cmd in [
            "wipe data",
            "am broadcast -a android.intent.action.MASTER_CLEAR",
            "dd if=/dev/zero of=/dev/block/x",
            "mkfs.ext4 /dev/x",
            "find /sdcard -name x -delete",
            "recovery --wipe_data",
        ] {
            assert_eq!(id(&format!("shell:{cmd}")), Some("wipe"), "{cmd}");
        }
        assert_eq!(id("sideload:1000000"), Some("wipe"));
        assert_eq!(id("sideload-host:1000000:65536"), Some("wipe"));
        assert_eq!(id("shell:find /sdcard -name x"), None);
    }

    #[test]
    fn transport_mode() {
        for b in [
            "tcpip:5555",
            "usb:",
            "root:",
            "unroot:",
            "remount:",
            "shell,v2,raw:remount",
        ] {
            assert_eq!(id(b), Some("transport-mode"), "{b}");
        }
    }

    #[test]
    fn port_forward_creation_asks_removal_passes() {
        assert_eq!(id("host:forward:tcp:1;tcp:2"), Some("port-forward"));
        assert_eq!(
            id("host-serial:emulator-5554:forward:tcp:1;tcp:2"),
            Some("port-forward")
        );
        assert_eq!(id("reverse:forward:tcp:1;tcp:2"), Some("port-forward"));
        assert_eq!(id("host:killforward:tcp:1"), None);
        assert_eq!(id("reverse:killforward:tcp:1"), None);
        assert_eq!(id("host:list-forward"), None);
    }

    #[test]
    fn backup_restore() {
        assert_eq!(id("backup: '-all'"), Some("backup"));
        assert_eq!(id("restore:"), Some("backup"));
    }

    #[test]
    fn ordinary_traffic_passes() {
        for b in [
            "sync:",
            "shell:true",
            "exec:screencap '-p'",
            "shell,v2,TERM=x:export ANDROID_LOG_TAGS=''; exec logcat '-d'",
            "host:devices-l",
            "host:features",
            "host:connect:10.0.0.9:5555",
            "host:disconnect:",
            "host:wait-for-any-device",
        ] {
            assert_eq!(id(b), None, "{b}");
        }
    }

    #[test]
    fn select_device_is_never_judged_by_a_rule() {
        assert_eq!(judge(&classify("host:tport:any")), Judgement::Allow);
    }

    /// 每条规则至少有一个 fixture 只靠它命中:去掉它,该 fixture 不再命中它。
    /// 防「规则写了但实际是别的规则在兜」的假绿。
    #[test]
    fn removing_any_rule_changes_the_verdict_of_some_fixture() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let mut bodies = Vec::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "up") {
                let bytes = std::fs::read(&p).unwrap();
                // 取第一条非选设备帧
                let mut rest = &bytes[..];
                while let crate::frame::Next::Frame { len } = crate::frame::next(rest) {
                    let req = classify(&String::from_utf8_lossy(&rest[4..len]));
                    if req != Request::SelectDevice {
                        bodies.push(req);
                        break;
                    }
                    rest = &rest[len..];
                }
            }
        }
        assert!(bodies.len() >= 41, "只解析出 {} 条", bodies.len());
        for (i, rule) in RULES.iter().enumerate() {
            let without: Vec<Rule> = RULES
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, r)| Rule {
                    id: r.id,
                    class: r.class,
                    what: r.what,
                    hit: r.hit,
                })
                .collect();
            // 判的是「档位」:去掉这条后,至少一个原本由它命中的 fixture 落回放行。
            // (只比 id 的话 `without` 里本就没有它,恒成立 —— 复核指出的假绿。)
            let changed = bodies.iter().any(|b| {
                first_hit(RULES, b).map(|r| r.id) == Some(rule.id)
                    && first_hit(&without, b).is_none()
            });
            assert!(changed, "规则 {} 没有任何 fixture 只靠它拦下", rule.id);
        }
    }
}
