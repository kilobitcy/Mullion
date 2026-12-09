//! 请求体归类。只看节点方向;不解析 server 回包。

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// `host:transport*` / `host:tport:*`:选设备,一律放行且继续解析下一帧。
    SelectDevice,
    /// 其余 `host*:` 请求。`rest` = 去掉 `host:` / `host-serial:` 等标签后的部分。
    Host { rest: String },
    /// `shell` / `exec` / `abb` / `abb_exec`。`line` = 命令行(abb 拼成 `cmd <参数…>`);
    /// 空串 = 不带命令(交互式)。
    Command { line: String },
    /// 其他设备服务(`sync:`、`reboot:`、`tcpip:`、`reverse:…`、`backup:` …),原文。
    Service { body: String },
}

const HOST_TAGS: &[&str] = &[
    "host:",
    "host-serial:",
    "host-usb:",
    "host-local:",
    "host-transport-id:",
];

pub(crate) fn classify(body: &str) -> Request {
    for tag in HOST_TAGS {
        if let Some(rest) = body.strip_prefix(tag) {
            // server 先剥掉 `host-serial:<序列号>:` 等前缀再判 `transport`/`tport:`,
            // 所以带前缀的选设备也是选设备 —— 若当成普通 host 请求放行,连接就进了
            // 透传,后面的服务请求不再判定(复核发现的失败即开)。序列号可能含冒号,
            // 按「某个冒号之后以它开头」判;`host:` 自己没有序列号,只看开头。
            let selects = |s: &str| s.starts_with("tport:") || s.starts_with("transport");
            if selects(rest) || (*tag != "host:" && rest_selects(rest, selects)) {
                return Request::SelectDevice;
            }
            return Request::Host {
                rest: rest.to_string(),
            };
        }
    }
    if let Some(args) = body
        .strip_prefix("abb_exec:")
        .or_else(|| body.strip_prefix("abb:"))
    {
        let line = if args.is_empty() {
            String::new()
        } else {
            format!("cmd {}", args.split('\0').collect::<Vec<_>>().join(" "))
        };
        return Request::Command { line };
    }
    if let Some(rest) = body.strip_prefix("exec:") {
        return Request::Command {
            line: rest.to_string(),
        };
    }
    // `shell:CMD` 或 `shell,<选项>:CMD`。选项里没有冒号(TERM 值不含冒号)。
    if let Some(after) = body.strip_prefix("shell") {
        if after.starts_with(':') || after.starts_with(',') {
            if let Some((_, cmd)) = after.split_once(':') {
                return Request::Command {
                    line: cmd.to_string(),
                };
            }
        }
    }
    Request::Service {
        body: body.to_string(),
    }
}

/// `rest` 的某个冒号之后是否以选设备关键字开头(`X:tport:any`、`h:5555:transport-any`)。
///
/// 冒号之前出现过 `forward` 的不算:`X:forward:tcp:1;localabstract:transport` 是建转发,
/// 若在这里认成选设备,它就不经判定直接放行了。序列号里不会有 `forward`。
fn rest_selects(rest: &str, selects: impl Fn(&str) -> bool) -> bool {
    rest.match_indices(':')
        .any(|(i, _)| !rest[..i].contains("forward") && selects(&rest[i + 1..]))
}

impl Request {
    pub(crate) fn summary(&self) -> String {
        match self {
            Request::Command { line } if line.trim().is_empty() => {
                "shell(交互式,无命令)".to_string()
            }
            Request::Command { line } => format!("shell: {line}"),
            Request::Host { rest } => format!("host:{rest}"),
            Request::Service { body } => body.clone(),
            Request::SelectDevice => "选择设备".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(body: &str) -> String {
        match classify(body) {
            Request::Command { line } => line,
            other => panic!("{body} → {other:?}"),
        }
    }

    #[test]
    fn device_selection_variants() {
        for b in [
            "host:tport:any",
            "host:tport:serial:emulator-5554",
            "host:transport:emulator-5554",
            "host:transport-any",
            "host:transport-usb",
            "host:transport-id:3",
            // 复核发现:带前缀的选设备原先被当成普通 host 请求放行,之后整条连接透传
            "host-serial:emulator-5554:tport:any",
            "host-serial:h:5555:transport-any",
            "host-usb:transport-any",
            "host-local:tport:any",
            "host-transport-id:1:tport:any",
        ] {
            assert_eq!(classify(b), Request::SelectDevice, "{b}");
        }
    }

    /// 选设备关键字出现在转发目标里时,仍是建转发,不能认成选设备而跳过判定。
    #[test]
    fn a_forward_whose_target_mentions_transport_is_still_a_host_request() {
        for b in [
            "host-serial:X:forward:tcp:1;localabstract:transport",
            "host:forward:tcp:1;localabstract:transport",
        ] {
            assert!(matches!(classify(b), Request::Host { .. }), "{b}");
        }
    }

    #[test]
    fn host_requests_lose_their_tag() {
        assert_eq!(
            classify("host:kill"),
            Request::Host {
                rest: "kill".into()
            }
        );
        assert_eq!(
            classify("host-serial:emulator-5554:features"),
            Request::Host {
                rest: "emulator-5554:features".into()
            }
        );
        assert_eq!(
            classify("host-transport-id:3:forward:tcp:1;tcp:2"),
            Request::Host {
                rest: "3:forward:tcp:1;tcp:2".into()
            }
        );
    }

    #[test]
    fn shell_v1_v2_raw_pty_all_yield_the_command_line() {
        assert_eq!(line("shell:true"), "true");
        assert_eq!(line("shell,v2,TERM=tmux-256color,raw:true"), "true");
        assert_eq!(line("shell,v2,TERM=tmux-256color,pty:"), "");
        assert_eq!(line("exec:screencap '-p'"), "screencap '-p'");
    }

    #[test]
    fn abb_args_are_nul_separated_and_become_a_cmd_line() {
        assert_eq!(
            line("abb_exec:package\0install\0-S\x00271021309"),
            "cmd package install -S 271021309"
        );
        assert_eq!(line("abb:package\0uninstall\0x"), "cmd package uninstall x");
        assert_eq!(line("abb_exec:"), "");
    }

    #[test]
    fn everything_else_is_a_service_kept_verbatim() {
        assert_eq!(
            classify("reboot:"),
            Request::Service {
                body: "reboot:".into()
            }
        );
        assert_eq!(
            classify("sync:"),
            Request::Service {
                body: "sync:".into()
            }
        );
        // `shellx:` 不是 shell
        assert_eq!(
            classify("shellx:a"),
            Request::Service {
                body: "shellx:a".into()
            }
        );
    }

    #[test]
    fn summary_shows_the_command_or_the_request() {
        assert_eq!(classify("shell,v2,raw:rm x").summary(), "shell: rm x");
        assert_eq!(classify("shell,v2,pty:").summary(), "shell(交互式,无命令)");
        assert_eq!(classify("reboot:recovery").summary(), "reboot:recovery");
        assert_eq!(classify("host:kill").summary(), "host:kill");
    }
}
