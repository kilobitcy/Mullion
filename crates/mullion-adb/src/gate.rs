//! 一条入站连接一个 `Gate`。选设备帧放行并继续解析;第一条非选设备帧定生死;
//! 之后原样透传。挂起询问期间到达的字节缓存,放行时一并转出。

use crate::frame::{self, Next};
use crate::request::{classify, Request};
use crate::rules::{judge, Class, Judgement, Rule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny,
    /// 无人应答(组装端计时,F390:60 秒)。
    Timeout,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// 转给本机 adb server。
    ToServer(Vec<u8>),
    /// 直接回给节点(拒绝时的 FAIL 帧)。
    ToNode(Vec<u8>),
    /// 挂起,等组装端问用户后调 [`Gate::resolve`]。
    Ask {
        rule: &'static Rule,
        summary: String,
    },
    /// 已拒绝(规则拒绝 / 用户拒绝 / 超时)。组装端据此写日志。
    Denied {
        rule: &'static Rule,
        summary: String,
    },
    /// 关闭两侧。
    Close,
}

enum State {
    Parsing,
    Pending {
        held: Vec<u8>,
        rule: &'static Rule,
        summary: String,
    },
    Pass,
    Closed,
}

pub struct Gate {
    buf: Vec<u8>,
    state: State,
}

pub(crate) const TIMEOUT_TEXT: &str = "denied by Mullion: timed out waiting for approval";

/// 挂起询问期间最多缓存这么多字节。正常 adb 客户端在收到 OKAY 前不发后续数据,
/// 超出只可能是非正常客户端;超了按拒绝处理,不无限吃内存(复核发现)。
pub(crate) const MAX_HELD: usize = 1024 * 1024;
pub(crate) const OVERFLOW_TEXT: &str =
    "denied by Mullion: too much data while waiting for approval";

fn fail(msg: &str) -> Vec<u8> {
    let mut v = format!("FAIL{:04x}", msg.len()).into_bytes();
    v.extend_from_slice(msg.as_bytes());
    v
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Self {
        Gate {
            buf: Vec::new(),
            state: State::Parsing,
        }
    }

    pub fn feed(&mut self, from_node: &[u8]) -> Vec<Action> {
        // Parsing 先单独处理:`drain` 要 `&mut self`,不能在借着 `self.state` 的 match 里调。
        if matches!(self.state, State::Parsing) {
            self.buf.extend_from_slice(from_node);
            return self.drain();
        }
        match &mut self.state {
            State::Pass if from_node.is_empty() => vec![],
            State::Pass => vec![Action::ToServer(from_node.to_vec())],
            State::Pending { held, .. } if held.len() + from_node.len() <= MAX_HELD => {
                held.extend_from_slice(from_node);
                vec![]
            }
            State::Pending { .. } => self.reject_pending(OVERFLOW_TEXT),
            State::Closed | State::Parsing => vec![],
        }
    }

    fn drain(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        loop {
            let len = match frame::next(&self.buf) {
                Next::Need => return out,
                Next::Bad => {
                    self.close();
                    out.push(Action::ToNode(fail("denied by Mullion: malformed request")));
                    out.push(Action::Close);
                    return out;
                }
                Next::Frame { len } => len,
            };
            let req = classify(&String::from_utf8_lossy(&self.buf[4..len]));
            if req == Request::SelectDevice {
                out.push(Action::ToServer(self.buf.drain(..len).collect()));
                continue;
            }
            let summary = req.summary();
            match judge(&req) {
                Judgement::Allow => {
                    self.state = State::Pass;
                    let rest = std::mem::take(&mut self.buf);
                    out.push(Action::ToServer(rest));
                }
                Judgement::Hit(rule) if rule.class == Class::Deny => {
                    self.close();
                    out.extend(denied(
                        rule,
                        summary,
                        &format!("denied by Mullion: {}", rule.id),
                    ));
                }
                Judgement::Hit(rule) => {
                    let held = std::mem::take(&mut self.buf);
                    out.push(Action::Ask {
                        rule,
                        summary: summary.clone(),
                    });
                    self.state = State::Pending {
                        held,
                        rule,
                        summary,
                    };
                }
            }
            return out;
        }
    }

    pub fn resolve(&mut self, verdict: Verdict) -> Vec<Action> {
        let State::Pending { .. } = self.state else {
            return vec![];
        };
        let State::Pending {
            held,
            rule,
            summary,
        } = std::mem::replace(&mut self.state, State::Closed)
        else {
            unreachable!()
        };
        match verdict {
            Verdict::Allow => {
                self.state = State::Pass;
                vec![Action::ToServer(held)]
            }
            Verdict::Deny => denied(rule, summary, &format!("denied by Mullion: {}", rule.id)),
            Verdict::Timeout => denied(rule, summary, TIMEOUT_TEXT),
        }
    }

    /// 挂起中直接拒绝(缓存超限)。组装端收到这里的 `Denied` 应撤掉对应的询问;
    /// 之后再 `resolve` 是空操作。
    fn reject_pending(&mut self, text: &str) -> Vec<Action> {
        match std::mem::replace(&mut self.state, State::Closed) {
            State::Pending { rule, summary, .. } => denied(rule, summary, text),
            other => {
                self.state = other;
                vec![]
            }
        }
    }

    fn close(&mut self) {
        self.state = State::Closed;
        self.buf.clear();
    }
}

fn denied(rule: &'static Rule, summary: String, text: &str) -> Vec<Action> {
    vec![
        Action::Denied { rule, summary },
        Action::ToNode(fail(text)),
        Action::Close,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(body: &str) -> Vec<u8> {
        let mut v = format!("{:04x}", body.len()).into_bytes();
        v.extend_from_slice(body.as_bytes());
        v
    }

    fn to_server(acts: &[Action]) -> Vec<u8> {
        acts.iter()
            .filter_map(|a| match a {
                Action::ToServer(b) => Some(b.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect()
    }

    #[test]
    fn fail_frame_matches_adb_wire_format() {
        assert_eq!(
            fail("denied by Mullion: rm"),
            b"FAIL0015denied by Mullion: rm"
        );
    }

    #[test]
    fn allowed_request_and_everything_after_it_pass_verbatim() {
        let mut g = Gate::new();
        let mut input = frame("host:tport:any");
        input.extend(frame("shell:true"));
        let a = g.feed(&input);
        assert_eq!(to_server(&a), input);
        assert_eq!(
            g.feed(b"\x00\x01anything"),
            vec![Action::ToServer(b"\x00\x01anything".to_vec())]
        );
    }

    #[test]
    fn device_selection_is_forwarded_before_the_service_request_arrives() {
        let mut g = Gate::new();
        let sel = frame("host:tport:any");
        assert_eq!(g.feed(&sel), vec![Action::ToServer(sel.clone())]);
        // 还在解析:下一帧仍要判定
        let a = g.feed(&frame("shell:rm x"));
        assert!(
            matches!(a[0], Action::Denied { rule, .. } if rule.id == "rm"),
            "{a:?}"
        );
    }

    #[test]
    fn denied_request_never_reaches_the_server() {
        let mut g = Gate::new();
        let a = g.feed(&frame("shell:rm x"));
        assert_eq!(to_server(&a), b"");
        assert_eq!(
            a[1],
            Action::ToNode(b"FAIL0015denied by Mullion: rm".to_vec())
        );
        assert_eq!(a[2], Action::Close);
        assert_eq!(g.feed(b"more"), vec![]);
    }

    #[test]
    fn ask_holds_bytes_until_allowed_then_releases_them_in_order() {
        let mut g = Gate::new();
        let req = frame("shell,v2,raw:");
        let a = g.feed(&req);
        assert!(matches!(&a[..], [Action::Ask { rule, .. }] if rule.id == "interactive-shell"));
        assert_eq!(g.feed(b"exit\n"), vec![]);
        let mut want = req.clone();
        want.extend_from_slice(b"exit\n");
        assert_eq!(g.resolve(Verdict::Allow), vec![Action::ToServer(want)]);
        assert_eq!(g.feed(b"x"), vec![Action::ToServer(b"x".to_vec())]);
    }

    #[test]
    fn ask_then_deny_and_timeout_send_their_own_fail_text() {
        let mut g = Gate::new();
        g.feed(&frame("reboot:"));
        let a = g.resolve(Verdict::Deny);
        assert_eq!(a[1], Action::ToNode(fail("denied by Mullion: power")));
        assert_eq!(a[2], Action::Close);

        let mut g = Gate::new();
        g.feed(&frame("reboot:"));
        let a = g.resolve(Verdict::Timeout);
        assert_eq!(a[1], Action::ToNode(fail(TIMEOUT_TEXT)));
    }

    #[test]
    fn flooding_while_an_ask_is_pending_is_denied_instead_of_buffered_forever() {
        let mut g = Gate::new();
        g.feed(&frame("reboot:"));
        assert_eq!(g.feed(&vec![0u8; MAX_HELD / 2]), vec![]);
        let a = g.feed(&vec![0u8; MAX_HELD]);
        assert!(
            matches!(a[0], Action::Denied { rule, .. } if rule.id == "power"),
            "{a:?}"
        );
        assert_eq!(a[1], Action::ToNode(fail(OVERFLOW_TEXT)));
        assert_eq!(a[2], Action::Close);
        assert_eq!(g.resolve(Verdict::Allow), vec![]);
        assert_eq!(g.feed(b"x"), vec![]);
    }

    #[test]
    fn resolve_without_a_pending_ask_is_a_no_op() {
        let mut g = Gate::new();
        assert_eq!(g.resolve(Verdict::Allow), vec![]);
        g.feed(&frame("shell:true"));
        assert_eq!(g.resolve(Verdict::Deny), vec![]);
    }

    #[test]
    fn malformed_header_fails_closed() {
        let mut g = Gate::new();
        let a = g.feed(b"zzzzhost:version");
        assert_eq!(
            a,
            vec![
                Action::ToNode(fail("denied by Mullion: malformed request")),
                Action::Close
            ]
        );
    }

    #[test]
    fn partial_frame_waits() {
        let mut g = Gate::new();
        assert_eq!(g.feed(b"0009host:"), vec![]);
        let a = g.feed(b"kill");
        assert!(matches!(a[0], Action::Denied { rule, .. } if rule.id == "kill-server"));
    }
}
