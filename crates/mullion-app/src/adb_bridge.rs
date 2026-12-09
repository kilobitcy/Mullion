//! F389:一条入站 adb 连接的桥接。节点 ⇄ `mullion_adb::Gate` ⇄ 本机 adb server。
//! 判据全在 `mullion-adb`(ADR-014),这里只做 IO 编排。

use mullion_adb::{Action, Gate, Rule, Verdict};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// F390:询问无人应答多久按拒绝。
pub const ASK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

pub const NO_SERVER_TEXT: &str = "denied by Mullion: adb server on Windows is not running";

/// 拒绝回调:规则 + 请求摘要。
pub type DeniedHook = Arc<dyn Fn(&'static Rule, &str) + Send + Sync>;

/// 组装端注入的回调。全是 `Fn`:桥接任务不认识 UI。
#[derive(Clone)]
pub struct Hooks {
    /// 发起一次询问。返回的接收端收到裁决;发送端被丢弃 = 拒绝。
    pub ask:
        Arc<dyn Fn(&'static Rule, String) -> tokio::sync::oneshot::Receiver<Verdict> + Send + Sync>,
    /// 撤回本连接正在显示的询问(超时或 Gate 自行拒绝)。
    pub withdraw: Arc<dyn Fn() + Send + Sync>,
    /// 写日志用(拒绝/超时)。
    pub on_denied: DeniedHook,
    /// 本机 adb server 连得上(None)/连不上(Some(原因))。
    pub on_server: Arc<dyn Fn(Option<String>) + Send + Sync>,
}

/// 挂起中的询问:裁决接收端 + 超时计时器。
type Pending = (
    tokio::sync::oneshot::Receiver<Verdict>,
    std::pin::Pin<Box<tokio::time::Sleep>>,
);

fn fail(msg: &str) -> Vec<u8> {
    let mut v = format!("FAIL{:04x}", msg.len()).into_bytes();
    v.extend_from_slice(msg.as_bytes());
    v
}

pub async fn bridge(
    node: mullion_ssh::tunnel::Duplex,
    server: std::net::SocketAddr,
    hooks: Hooks,
    ask_timeout: std::time::Duration,
) {
    let (mut node_r, node_w) = tokio::io::split(node);
    let node_w = Arc::new(tokio::sync::Mutex::new(node_w));
    let sock = match tokio::net::TcpStream::connect(server).await {
        Ok(s) => {
            (hooks.on_server)(None);
            s
        }
        Err(e) => {
            (hooks.on_server)(Some(format!("本机 adb 未运行({e})")));
            let mut w = node_w.lock().await;
            let _ = w.write_all(&fail(NO_SERVER_TEXT)).await;
            let _ = w.shutdown().await;
            return;
        }
    };
    let (mut srv_r, mut srv_w) = sock.into_split();
    // server → 节点:原样
    let down = {
        let node_w = node_w.clone();
        async move {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match srv_r.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if node_w.lock().await.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    };
    // 节点 → Gate → server
    let up = async {
        let mut gate = Gate::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut pending: Option<Pending> = None;
        loop {
            let acts = if let Some((rx, sleep)) = pending.as_mut() {
                tokio::select! {
                    v = rx => {
                        pending = None;
                        gate.resolve(v.unwrap_or(Verdict::Deny))
                    }
                    _ = sleep.as_mut() => {
                        pending = None;
                        (hooks.withdraw)();
                        gate.resolve(Verdict::Timeout)
                    }
                    r = node_r.read(&mut buf) => match r {
                        Ok(0) | Err(_) => { (hooks.withdraw)(); return false; }
                        Ok(n) => gate.feed(&buf[..n]),
                    },
                }
            } else {
                match node_r.read(&mut buf).await {
                    // 节点关了写端(`adb exec-in` 之类发完即关):向 server 也半关,
                    // 但回包方向继续送完 —— 直接收工会把 server 的回包截掉。
                    Ok(0) => {
                        let _ = srv_w.shutdown().await;
                        return true;
                    }
                    Err(_) => return false,
                    Ok(n) => gate.feed(&buf[..n]),
                }
            };
            for a in acts {
                match a {
                    Action::ToServer(b) => {
                        if srv_w.write_all(&b).await.is_err() {
                            return false;
                        }
                    }
                    Action::ToNode(b) => {
                        if node_w.lock().await.write_all(&b).await.is_err() {
                            return false;
                        }
                    }
                    Action::Ask { rule, summary } => {
                        let rx = (hooks.ask)(rule, summary);
                        pending = Some((rx, Box::pin(tokio::time::sleep(ask_timeout))));
                    }
                    Action::Denied { rule, summary } => {
                        if pending.take().is_some() {
                            (hooks.withdraw)();
                        }
                        (hooks.on_denied)(rule, &summary);
                    }
                    Action::Close => {
                        let _ = node_w.lock().await.shutdown().await;
                        return false;
                    }
                }
            }
        }
    };
    // 任一方向结束即整体结束(节点只是半关时除外,见上);返回时两侧 socket/流随 drop 关闭。
    tokio::pin!(down);
    let drain = tokio::select! { d = up => d, _ = &mut down => false };
    if drain {
        down.await;
    }
    let _ = node_w.lock().await.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn frame(body: &str) -> Vec<u8> {
        mullion_adb::devices::host_request(body)
    }

    /// 假 adb server:收到什么都记下,对每个请求帧回 OKAY。
    async fn fake_server() -> (std::net::SocketAddr, Arc<Mutex<Vec<u8>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let s3 = s2.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = c.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        s3.lock().unwrap().extend_from_slice(&buf[..n]);
                        let _ = c.write_all(b"OKAY").await;
                    }
                });
            }
        });
        (addr, seen)
    }

    fn hooks(verdict: Option<Verdict>) -> (Hooks, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (l1, l2, l3, l4) = (log.clone(), log.clone(), log.clone(), log.clone());
        let h = Hooks {
            ask: Arc::new(move |rule, _summary| {
                l1.lock().unwrap().push(format!("ask:{}", rule.id));
                let (tx, rx) = tokio::sync::oneshot::channel();
                if let Some(v) = verdict {
                    let _ = tx.send(v);
                } else {
                    std::mem::forget(tx);
                }
                rx
            }),
            withdraw: Arc::new(move || l2.lock().unwrap().push("withdraw".into())),
            on_denied: Arc::new(move |rule, _| {
                l3.lock().unwrap().push(format!("denied:{}", rule.id))
            }),
            on_server: Arc::new(move |f: Option<String>| {
                l4.lock().unwrap().push(format!("server:{}", f.is_some()))
            }),
        };
        (h, log)
    }

    async fn read_all(mut node: tokio::io::DuplexStream) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            node.read_to_end(&mut out),
        )
        .await;
        out
    }

    #[tokio::test]
    async fn an_allowed_request_reaches_the_server_and_the_reply_comes_back() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, _) = hooks(None);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("host:devices")).await.unwrap();
        let mut ok = [0u8; 4];
        node.read_exact(&mut ok).await.unwrap();
        assert_eq!(&ok, b"OKAY");
        assert_eq!(&*seen.lock().unwrap(), &frame("host:devices"));
        drop(node);
        let _ = t.await;
    }

    #[tokio::test]
    async fn a_denied_rule_never_reaches_the_server() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, log) = hooks(None);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("shell:rm -rf /sdcard/x"))
            .await
            .unwrap();
        let out = read_all(node).await;
        assert!(
            String::from_utf8_lossy(&out).contains("denied by Mullion: rm"),
            "{out:?}"
        );
        assert!(seen.lock().unwrap().is_empty());
        assert!(log.lock().unwrap().contains(&"denied:rm".to_string()));
        let _ = t.await;
    }

    #[tokio::test]
    async fn an_ask_that_is_allowed_lets_the_held_request_through() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, log) = hooks(Some(Verdict::Allow));
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("reboot:")).await.unwrap();
        let mut ok = [0u8; 4];
        node.read_exact(&mut ok).await.unwrap();
        assert_eq!(&*seen.lock().unwrap(), &frame("reboot:"));
        assert!(log.lock().unwrap().contains(&"ask:power".to_string()));
        drop(node);
        let _ = t.await;
    }

    #[tokio::test]
    async fn an_unanswered_ask_times_out_into_a_denial_and_withdraws_the_dialog() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, log) = hooks(None);
        let t = tokio::spawn(bridge(
            Box::new(ours),
            addr,
            h,
            std::time::Duration::from_millis(50),
        ));
        node.write_all(&frame("reboot:")).await.unwrap();
        let out = read_all(node).await;
        assert!(String::from_utf8_lossy(&out).contains("timed out waiting for approval"));
        assert!(seen.lock().unwrap().is_empty());
        assert!(log.lock().unwrap().contains(&"withdraw".to_string()));
        let _ = t.await;
    }

    #[tokio::test]
    async fn a_node_that_half_closes_still_gets_the_servers_reply() {
        // `adb exec-in` 之类:客户端发完就关写端,回包还要照常送回。
        let (addr, _seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, _) = hooks(None);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("host:devices")).await.unwrap();
        node.shutdown().await.unwrap();
        let out = read_all(node).await;
        assert_eq!(out, b"OKAY", "{out:?}");
        let _ = t.await;
    }

    #[tokio::test]
    async fn no_adb_server_answers_with_a_fail_not_a_silent_close() {
        // 拿一个刚释放的端口:bind 再 drop
        let addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, log) = hooks(None);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("host:devices")).await.unwrap();
        let out = read_all(node).await;
        assert!(String::from_utf8_lossy(&out).starts_with("FAIL"), "{out:?}");
        assert!(log.lock().unwrap().contains(&"server:true".to_string()));
        let _ = t.await;
    }

    #[tokio::test]
    async fn node_eof_while_an_ask_is_pending_withdraws_the_dialog() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (h, log) = hooks(None);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("reboot:")).await.unwrap();
        // 等询问发出后再断开
        for _ in 0..100 {
            if log.lock().unwrap().contains(&"ask:power".to_string()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        drop(node);
        tokio::time::timeout(std::time::Duration::from_secs(5), t)
            .await
            .unwrap()
            .unwrap();
        assert!(log.lock().unwrap().contains(&"withdraw".to_string()));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_dropped_verdict_sender_counts_as_deny() {
        let (addr, seen) = fake_server().await;
        let (mut node, ours) = tokio::io::duplex(64 * 1024);
        let (mut h, _) = hooks(None);
        h.ask = Arc::new(|_, _| tokio::sync::oneshot::channel().1);
        let t = tokio::spawn(bridge(Box::new(ours), addr, h, ASK_TIMEOUT));
        node.write_all(&frame("reboot:")).await.unwrap();
        let out = read_all(node).await;
        assert!(
            String::from_utf8_lossy(&out).contains("denied by Mullion: power"),
            "{out:?}"
        );
        assert!(seen.lock().unwrap().is_empty());
        let _ = t.await;
    }
}
