//! F112/F113 端到端:`-R` 远程转发与 `-D` 动态转发,对着进程内假 sshd 跑。
//!
//! 这两类转发**没有一行能靠纯单测覆盖**:
//! - `-R` 的入站方向是「服务端主动开 channel 过来」,构造不出假的
//!   `russh::Channel`,只能真起一个会回连的 sshd;
//! - `-D` 的正确性判据是「一个真的 SOCKS5 客户端能不能走通」,而不是
//!   「我写出去的字节符合我自己的理解」。
//!
//! `-D` 那条测试刻意用 `mullion_ssh::proxy::socks5_handshake`(F4 的 SOCKS5
//! **客户端**)去打 F113 的 SOCKS5 **服务端**:两边是分别照 RFC 1928 写的,
//! 谁把字节序理解反了都会当场红。自己写一个「符合我实现」的假客户端就没有
//! 这个检测力。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mullion_ssh::config::{AuthMethod, SshConfig};
use mullion_ssh::known_hosts::{Fingerprint, HostKeyDecision, HostKeyFuture, HostKeyPolicy};
use mullion_ssh::tunnel::{
    spawn_tunnel, spawn_tunnel_with, Forward, RemoteTarget, TunnelDial, TunnelOpts, TunnelState,
};
use russh::server::{Auth, Handler, Msg, Session};
use russh::Channel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const USER: &str = "fwduser";
const PASSWORD: &str = "fwd-password";

/// 服务端回连时拿到的回显字节。`-R` 那条测试的最终判据。
type Echoed = Arc<Mutex<Vec<u8>>>;

/// 假 sshd:同时支持 `-D` 需要的 `direct-tcpip` 和 `-R` 需要的 `tcpip-forward`。
struct FwdHandler {
    /// `false` = 模拟 sshd 拒绝远端侦听(端口被占 / `AllowTcpForwarding no`)。
    allow_forward: bool,
    echoed: Echoed,
}

impl Handler for FwdHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == USER && password == PASSWORD {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    /// `-D` 的远端侧:真去连客户端点名的地址并对搬。SOCKS5 请求里的目标
    /// 就是从这里出去的 —— 所以这条路径能证明「域名/地址原样送到了远端」。
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let upstream = match TcpStream::connect((host_to_connect, port_to_connect as u16)).await {
            Ok(s) => s,
            Err(_) => return Ok(false),
        };
        let mut tunnel = channel.into_stream();
        tokio::spawn(async move {
            let mut upstream = upstream;
            let _ = tokio::io::copy_bidirectional(&mut tunnel, &mut upstream).await;
        });
        Ok(true)
    }

    /// `-R`:接受侦听请求后**立刻**开一条 `forwarded-tcpip` 回连,
    /// 模拟「远端那个端口上来了一个连接」。
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        if !self.allow_forward {
            return Ok(false);
        }
        let handle = session.handle();
        let (addr, p) = (address.to_string(), *port);
        let echoed = self.echoed.clone();
        // 不等不睡:客户端那侧的接收端在握手之前就装好了(见
        // `establish_forwarding`),回连来早了会进缓冲,不会丢。
        tokio::spawn(async move {
            let Ok(ch) = handle
                .channel_open_forwarded_tcpip(addr, p, "10.0.0.1", 5555)
                .await
            else {
                return;
            };
            let mut s = ch.into_stream();
            if s.write_all(b"PING").await.is_err() {
                return;
            }
            let mut buf = [0u8; 4];
            if s.read_exact(&mut buf).await.is_ok() {
                *echoed.lock().unwrap() = buf.to_vec();
            }
            // F401:回连通道保持打开(模拟 sshd 会话还在跑命令),否则 `s` 一 drop 就关通道,
            // 本机侧会因对端先关而断开,盖掉「停隧道时本机侧是否被切断」这个判据。
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        Ok(true)
    }
}

async fn spawn_fwd_server(allow_forward: bool, echoed: Echoed) -> std::net::SocketAddr {
    let host_key =
        russh::keys::load_secret_key("tests/fixtures/server_hostkey", None).expect("load hostkey");
    let mut config = russh::server::Config::default();
    config.keys.push(host_key);
    let config = Arc::new(config);

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind sshd");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let config = config.clone();
            let echoed = echoed.clone();
            tokio::spawn(async move {
                let _ = russh::server::run_stream(
                    config,
                    stream,
                    FwdHandler {
                        allow_forward,
                        echoed,
                    },
                )
                .await;
            });
        }
    });
    addr
}

/// 一个普通 TCP 回显服务。`-R` 里它是**本机**的目标,`-D` 里它是**远端**的目标
/// —— 同一个进程内两种角色,因为方向是由转发类型决定的,不是由它自己决定的。
async fn spawn_tcp_echo() -> std::net::SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    addr
}

/// 夹在客户端和假 sshd 之间的 TCP 代理。`frozen` 置位后两个方向都不再搬字节、
/// 也不关 socket —— 模拟高延迟代理链路「半死」:TCP 还连着,但什么都不回。
async fn spawn_freezable_proxy(
    upstream: std::net::SocketAddr,
    frozen: Arc<std::sync::atomic::AtomicBool>,
) -> std::net::SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect(upstream).await else {
                return;
            };
            let (cr, cw) = client.into_split();
            let (sr, sw) = server.into_split();
            for (mut r, mut w) in [(cr, sw), (sr, cw)].map(|(r, w)| {
                (
                    Box::new(r) as Box<dyn tokio::io::AsyncRead + Unpin + Send>,
                    Box::new(w) as Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
                )
            }) {
                let frozen = frozen.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = match r.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        // 冻结后把读到的字节扣下,永远不转发(半死链路)
                        while frozen.load(std::sync::atomic::Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        if w.write_all(&buf[..n]).await.is_err() {
                            return;
                        }
                    }
                });
            }
        }
    });
    addr
}

/// 掐断链路的代理:`kill` 置位后两个方向立刻关 socket,新连接也立刻被关。
async fn spawn_killable_proxy(
    upstream: std::net::SocketAddr,
    kill: Arc<std::sync::atomic::AtomicBool>,
) -> std::net::SocketAddr {
    use std::sync::atomic::Ordering;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect(upstream).await else {
                return;
            };
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let kill = kill.clone();
            tokio::spawn(async move {
                let (mut a, mut b) = ([0u8; 4096], [0u8; 4096]);
                loop {
                    if kill.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::select! {
                        r = cr.read(&mut a) => match r {
                            Ok(0) | Err(_) => return,
                            Ok(n) => if sw.write_all(&a[..n]).await.is_err() { return },
                        },
                        r = sr.read(&mut b) => match r {
                            Ok(0) | Err(_) => return,
                            Ok(n) => if cw.write_all(&b[..n]).await.is_err() { return },
                        },
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            });
        }
    });
    addr
}

/// 本机目标:接受一个连接后一直读,读到 EOF 就置位 `closed`。
/// 它代表 Windows 上的 sshd —— `closed` 置位 = sshd 看到断连 = 看门狗会清树。
async fn spawn_eof_sensing_target(
    closed: Arc<std::sync::atomic::AtomicBool>,
    accepted: Arc<std::sync::atomic::AtomicBool>,
) -> std::net::SocketAddr {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        accepted.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut buf = [0u8; 1024];
        loop {
            match sock.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let _ = sock.write_all(&buf[..n]).await;
                }
            }
        }
        closed.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    addr
}

struct AcceptAll;
impl HostKeyPolicy for AcceptAll {
    fn decide<'a>(&'a self, _h: &'a str, _a: &'a str, _f: &'a Fingerprint) -> HostKeyFuture<'a> {
        Box::pin(async { HostKeyDecision::Accept })
    }
}

fn dial_to(sshd: std::net::SocketAddr) -> TunnelDial {
    TunnelDial {
        routes: mullion_ssh::route_pick::single(SshConfig {
            host: sshd.ip().to_string(),
            port: sshd.port(),
            user: USER.into(),
            auth: AuthMethod::Password(PASSWORD.into()),
            cols: 80,
            rows: 24,
            term: "xterm-256color".into(),
            hops: Vec::new(),
        }),
        ledger: Default::default(),
        first_policy: Arc::new(AcceptAll),
        retry_policy: Arc::new(AcceptAll),
    }
}

/// 轮询到条件成立,超时就返回 false。不用固定 sleep:建链在 CI 上耗时不定,
/// 睡死数会变成偶发红(而偶发红最后总是被人加个 `#[ignore]` 干掉)。
async fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..300 {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cond()
}

fn sink() -> (Arc<Mutex<Vec<TunnelState>>>, mullion_ssh::tunnel::StateSink) {
    let seen: Arc<Mutex<Vec<TunnelState>>> = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    (seen, Arc::new(move |st| s.lock().unwrap().push(st)))
}

/// F112 主路径:服务端在远端侦听口上收到连接 → 开 `forwarded-tcpip` 回来 →
/// **本机**去连目标 → 字节双向通。
///
/// 断言落在服务端拿到的回显上,而不是「状态变成了 Running」—— 后者只证明
/// `tcpip-forward` 请求被接受了,证明不了回连真的接上了本机目标。
#[tokio::test]
async fn remote_forward_pipes_a_server_initiated_connection_to_the_local_target() {
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed.clone()).await;
    let (seen, on_state) = sink();

    let _handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18080,
            target: RemoteTarget::Tcp("127.0.0.1".into(), echo.port()),
            on_target: Arc::new(|_| {}),
        },
        dial_to(sshd),
        on_state,
    );

    let got = { || !echoed.lock().unwrap().is_empty() };
    assert!(
        wait_for(got).await,
        "服务端的回连没能通到本机目标,状态轨迹: {:?}",
        seen.lock().unwrap()
    );
    assert_eq!(
        &*echoed.lock().unwrap(),
        b"PING",
        "回连里的字节必须原样往返 —— 只连上不搬字节等于没转发"
    );
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, TunnelState::Running)),
        "转发通了却没上报 Running,状态栏会一直显示建链中"
    );
}

/// F389:Handoff 目标 —— 回连的字节流原样交给调用方,不连任何本机 TCP 目标。
/// 假 sshd 回连后写 `PING` 并读 4 字节存入 `echoed`;调用方读到 `PING` 后回 `PONG`。
/// 两个方向都对上才算流真的交到了调用方手里。
///
/// 自证会变红:把 `serve_remote` 的 Handoff 分支改成 `drop(stream)` → 等不到 `PONG`。
#[tokio::test]
async fn remote_forward_hands_the_stream_to_the_caller_instead_of_dialing() {
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed.clone()).await;
    let (seen, on_state) = sink();
    let received: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let r = received.clone();

    let _handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18090,
            target: RemoteTarget::Handoff(Arc::new(move |mut s| {
                let r = r.clone();
                Box::pin(async move {
                    let mut buf = [0u8; 4];
                    if s.read_exact(&mut buf).await.is_ok() {
                        *r.lock().unwrap() = buf.to_vec();
                        let _ = s.write_all(b"PONG").await;
                        let _ = s.flush().await;
                    }
                    // 保持流打开,等服务端读完(返回即 drop = 关 channel)
                    tokio::time::sleep(Duration::from_secs(2)).await;
                })
            })),
            on_target: Arc::new(|_| {}),
        },
        dial_to(sshd),
        on_state,
    );

    let got = { || !echoed.lock().unwrap().is_empty() };
    assert!(
        wait_for(got).await,
        "回连的字节流没有交到调用方,状态轨迹: {:?}",
        seen.lock().unwrap()
    );
    assert_eq!(
        &*received.lock().unwrap(),
        b"PING",
        "调用方应读到服务端写的字节"
    );
    assert_eq!(
        &*echoed.lock().unwrap(),
        b"PONG",
        "服务端应读到调用方写的字节"
    );
}

/// 本机目标连不上时必须**报出来**,而不是静默关掉回连。
///
/// 实报(2026-12-07):隧道的本地目标端口填错,远端每次连进来都在 2 秒后被
/// 关掉、一个字节没有,而隧道行一直显示「运行中」—— 用户只能在远端看到
/// 上层协议的 `protocol fault`,Mullion 这边零提示。隧道本身不判死(远端还在
/// 侦听,本机服务起来后下一次回连就通),所以走的是旁路上报,不是 `Failed`。
///
/// 自证会变红:把 `serve_remote` 里连接失败分支的上报删掉 → 等不到那条通知。
#[tokio::test]
async fn remote_forward_reports_a_local_target_that_refuses_the_connection() {
    // 占一个端口再放掉:拿到一个此刻确定没人侦听的端口号。
    let dead = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let (seen, on_state) = sink();
    let faults: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let f = faults.clone();

    let _handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18082,
            target: RemoteTarget::Tcp("127.0.0.1".into(), dead),
            on_target: Arc::new(move |fault| f.lock().unwrap().push(fault)),
        },
        dial_to(sshd),
        on_state,
    );

    let got = { || !faults.lock().unwrap().is_empty() };
    assert!(
        wait_for(got).await,
        "本机目标连不上却没有任何上报,状态轨迹: {:?}",
        seen.lock().unwrap()
    );
    let first = faults.lock().unwrap()[0].clone();
    let why = first.expect("第一条上报应当是故障,不是「恢复」");
    assert!(
        why.contains(&format!("127.0.0.1:{dead}")),
        "上报要点名是哪个本机目标,实际: {why}"
    );
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, TunnelState::Failed(_))),
        "本机目标连不上不该把整条隧道判死,状态轨迹: {:?}",
        seen.lock().unwrap()
    );
}

/// 服务端拒绝 `tcpip-forward`(远端端口被占 / `AllowTcpForwarding no`)时,
/// **第一次就停**,不进退避。
///
/// 自证会变红:把 `RemoteForwardDenied` 从 `tunnel::is_fatal` 里去掉 ——
/// 轨迹里会出现 `Reconnecting`,下面那条断言当场红。而它的实际后果是
/// 客户端对着一台永远会拒绝的 sshd 重拨 8 次,最长拖 2 分钟才给出结论。
#[tokio::test]
async fn remote_forward_denied_by_the_server_gives_up_without_retrying() {
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(false, echoed).await;
    let (seen, on_state) = sink();

    let _handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18081,
            target: RemoteTarget::Tcp("127.0.0.1".into(), 1),
            on_target: Arc::new(|_| {}),
        },
        dial_to(sshd),
        on_state,
    );

    let failed = {
        || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| matches!(s, TunnelState::Failed(_)))
        }
    };
    assert!(
        wait_for(failed).await,
        "被拒绝必须落到 Failed,实际轨迹: {:?}",
        seen.lock().unwrap()
    );
    let states = seen.lock().unwrap().clone();
    assert!(
        !states
            .iter()
            .any(|s| matches!(s, TunnelState::Reconnecting { .. })),
        "远端拒绝侦听不会因为重试而改变,不该进退避。实际轨迹: {states:?}"
    );
    let Some(TunnelState::Failed(why)) =
        states.iter().find(|s| matches!(s, TunnelState::Failed(_)))
    else {
        unreachable!()
    };
    assert!(
        why.contains("18081"),
        "失败原因要点名是哪个远端端口,实际: {why}"
    );
}

/// F113 主路径:本机 SOCKS5 端口 → SSH → 远端目标。
///
/// 客户端用的是 F4 那份**独立写成**的 SOCKS5 客户端(`proxy::socks5_handshake`),
/// 不是照着服务端实现反写的假客户端 —— 两边只要有一侧把 RFC 1928 理解错,
/// 这条就红。
#[tokio::test]
async fn dynamic_forward_lets_a_real_socks5_client_reach_the_remote_target() {
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let (seen, on_state) = sink();

    // 端口交给内核:测试不许跟别的进程抢固定端口。
    let listener = mullion_ssh::tunnel::bind_listener(mullion_ssh::tunnel::bind_addr(false, 0))
        .await
        .unwrap();
    let socks = listener.local_addr().unwrap();
    let _handle = spawn_tunnel(Forward::Dynamic { listener }, dial_to(sshd), on_state);

    let running = {
        || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| matches!(s, TunnelState::Running))
        }
    };
    assert!(
        wait_for(running).await,
        "SOCKS5 隧道没起来,轨迹: {:?}",
        seen.lock().unwrap()
    );

    let mut client = TcpStream::connect(socks).await.unwrap();
    mullion_ssh::proxy::socks5_handshake(
        &mut client,
        "本机 -D",
        None,
        &echo.ip().to_string(),
        echo.port(),
    )
    .await
    .expect("SOCKS5 协商应当成功");

    client.write_all(b"HELLO").await.unwrap();
    let mut buf = [0u8; 5];
    client.read_exact(&mut buf).await.unwrap();
    assert_eq!(
        &buf, b"HELLO",
        "字节要经 SSH 打到远端目标再原样回来 —— 只协商成功不搬字节等于没转发"
    );
}

/// SOCKS5 里不受支持的命令必须回一个 REP 码再断,而不是静默断开。
///
/// 静默断开会让客户端以为是网络问题,于是去查防火墙 —— 而它真正需要做的是
/// 换一种代理(UDP 在 SSH 的 `direct-tcpip` 上没有承载,见设计 D8)。
#[tokio::test]
async fn dynamic_forward_answers_udp_associate_with_a_refusal_not_silence() {
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let (seen, on_state) = sink();
    let listener = mullion_ssh::tunnel::bind_listener(mullion_ssh::tunnel::bind_addr(false, 0))
        .await
        .unwrap();
    let socks = listener.local_addr().unwrap();
    let _handle = spawn_tunnel(Forward::Dynamic { listener }, dial_to(sshd), on_state);

    let running = {
        || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|s| matches!(s, TunnelState::Running))
        }
    };
    assert!(wait_for(running).await);

    let mut client = TcpStream::connect(socks).await.unwrap();
    client.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
    let mut sel = [0u8; 2];
    client.read_exact(&mut sel).await.unwrap();
    assert_eq!(sel, [0x05, 0x00]);
    // UDP ASSOCIATE,ATYP=IPv4。
    client
        .write_all(&[0x05, 0x03, 0x00, 0x01, 1, 2, 3, 4, 0, 53])
        .await
        .unwrap();
    let mut rep = [0u8; 10];
    client.read_exact(&mut rep).await.unwrap();
    assert_eq!(
        rep[1], 0x07,
        "必须回「命令不支持」,实际 REP={:#04x}",
        rep[1]
    );
}

/// F401:停隧道 = 收回执行权。链路半死时 `cancel_remote_forward`/`disconnect`
/// 收不到应答;如果逐连接搬运任务还握着本机 socket,Windows 上的 sshd 看不到
/// 断连,正在跑的命令就继续跑。
///
/// 自证会变红:把 `serve_remote` 里的 `JoinSet` 换回裸 `tokio::spawn`,
/// 500ms 内 `closed` 等不到。等待窗口必须远小于 `TEARDOWN_STEP`(3 秒),
/// 否则回退成裸 spawn 也会在 cancel/disconnect 超时之后断开而假绿。
#[tokio::test]
async fn stopping_a_remote_forward_on_a_frozen_link_still_closes_the_local_side() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let closed = Arc::new(AtomicBool::new(false));
    let accepted = Arc::new(AtomicBool::new(false));
    let target = spawn_eof_sensing_target(closed.clone(), accepted.clone()).await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed.clone()).await;
    let frozen = Arc::new(AtomicBool::new(false));
    let proxy = spawn_freezable_proxy(sshd, frozen.clone()).await;
    let (_seen, on_state) = sink();

    let handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18081,
            target: RemoteTarget::Tcp("127.0.0.1".into(), target.port()),
            on_target: Arc::new(|_| {}),
        },
        dial_to(proxy),
        on_state,
    );
    assert!(
        wait_for(|| accepted.load(Ordering::SeqCst)).await,
        "回连没接上本机目标"
    );
    assert!(
        wait_for(|| !echoed.lock().unwrap().is_empty()).await,
        "回连没通"
    );

    // 先等一会儿再查:瞬时检查在本机侧"稍后才断"时抓不住
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !closed.load(Ordering::SeqCst),
        "停止之前本机侧就已断开,判据无效"
    );

    frozen.store(true, Ordering::SeqCst);
    handle.stop();
    let t0 = std::time::Instant::now();
    while !closed.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_millis(500) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        closed.load(Ordering::SeqCst),
        "链路半死时停隧道,本机目标 500ms 内没看到断连 —— Windows 上的命令会继续跑"
    );
}

/// F401:收尾任务靠 `stop_and_wait` 判断「隧道真断了」再停 sshd。链路半死时
/// 它不能无限等,否则 sshd 永远停不掉。
#[tokio::test]
async fn stop_and_wait_returns_within_its_limit_on_a_frozen_link() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed.clone()).await;
    let frozen = Arc::new(AtomicBool::new(false));
    let proxy = spawn_freezable_proxy(sshd, frozen.clone()).await;
    let (seen, on_state) = sink();
    let mut handle = spawn_tunnel(
        Forward::Remote {
            bind: "127.0.0.1",
            port: 18082,
            target: RemoteTarget::Tcp("127.0.0.1".into(), echo.port()),
            on_target: Arc::new(|_| {}),
        },
        dial_to(proxy),
        on_state,
    );
    let running = {
        let s = seen.clone();
        move || {
            s.lock()
                .unwrap()
                .iter()
                .any(|x| matches!(x, TunnelState::Running))
        }
    };
    assert!(wait_for(running).await);
    frozen.store(true, Ordering::SeqCst);
    let t0 = std::time::Instant::now();
    handle.stop_and_wait(Duration::from_secs(2)).await;
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "stop_and_wait 超过上限仍未返回: {:?}",
        t0.elapsed()
    );
    assert!(
        handle.is_finished(),
        "返回时监管任务必须已经结束(正常退出或被 abort)"
    );
}

fn remote_forward(port: u16, target_port: u16) -> Forward {
    Forward::Remote {
        bind: "127.0.0.1",
        port,
        target: RemoteTarget::Tcp("127.0.0.1".into(), target_port),
        on_target: Arc::new(|_| {}),
    }
}
fn count(seen: &Arc<Mutex<Vec<TunnelState>>>, f: impl Fn(&TunnelState) -> bool) -> usize {
    seen.lock().unwrap().iter().filter(|s| f(s)).count()
}

// 对照组:默认选项下链路被掐断会进退避重连。没有它,下面「不重连」可能只是代理没真断而假绿。
#[tokio::test]
async fn by_default_a_dropped_link_goes_into_backoff_and_redials() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let kill = Arc::new(AtomicBool::new(false));
    let proxy = spawn_killable_proxy(sshd, kill.clone()).await;
    let (seen, on_state) = sink();
    let _h = spawn_tunnel(remote_forward(18091, echo.port()), dial_to(proxy), on_state);
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Running)) == 1).await);
    kill.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| count(&seen, |s| matches!(s, TunnelState::Reconnecting { .. })) >= 1).await,
        "对照组:默认选项掐断链路后应进 Reconnecting,实际 {:?}",
        seen.lock().unwrap()
    );
}

#[tokio::test]
async fn end_on_disconnect_fails_and_never_redials_after_the_link_drops() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let kill = Arc::new(AtomicBool::new(false));
    let proxy = spawn_killable_proxy(sshd, kill.clone()).await;
    let (seen, on_state) = sink();
    let h = spawn_tunnel_with(
        remote_forward(18092, echo.port()),
        dial_to(proxy),
        on_state,
        TunnelOpts {
            end_on_disconnect: true,
        },
    );
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Running)) == 1).await);
    kill.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| count(&seen, |s| matches!(s, TunnelState::Failed(_))) == 1).await,
        "掐断后必须落到 Failed,实际 {:?}",
        seen.lock().unwrap()
    );
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let st = seen.lock().unwrap().clone();
    assert_eq!(
        st.iter()
            .filter(|s| matches!(s, TunnelState::Connecting))
            .count(),
        1,
        "不得再次拨号,实际轨迹 {st:?}"
    );
    assert!(
        !st.iter()
            .any(|s| matches!(s, TunnelState::Reconnecting { .. })),
        "不得进退避,实际轨迹 {st:?}"
    );
    assert!(h.is_finished(), "Failed 之后监管任务必须已结束(不重拨)");
}

#[tokio::test]
async fn end_on_disconnect_also_fails_immediately_when_the_server_denies_the_listen() {
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(false, echoed).await;
    let (seen, on_state) = sink();
    let _h = spawn_tunnel_with(
        remote_forward(18093, 1),
        dial_to(sshd),
        on_state,
        TunnelOpts {
            end_on_disconnect: true,
        },
    );
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Failed(_))) == 1).await);
    assert_eq!(
        count(&seen, |s| matches!(s, TunnelState::Reconnecting { .. })),
        0
    );
    assert_eq!(
        count(&seen, |s| matches!(s, TunnelState::Connecting)),
        1,
        "被拒不得再次拨号,实际 {:?}",
        seen.lock().unwrap()
    );
}

// 竞态:用户停止与断线并发时以用户意图为准,不能把一次主动停止报成 Failed。
// 窗口很窄,所以循环多轮,任一轮出现 Failed 即失败。
#[tokio::test]
async fn end_on_disconnect_reports_stopped_not_failed_when_stop_wins() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    for round in 0..20 {
        let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
        let sshd = spawn_fwd_server(true, echoed).await;
        let kill = Arc::new(AtomicBool::new(false));
        let proxy = spawn_killable_proxy(sshd, kill.clone()).await;
        let (seen, on_state) = sink();
        let h = spawn_tunnel_with(
            remote_forward(18094, echo.port()),
            dial_to(proxy),
            on_state,
            TunnelOpts {
                end_on_disconnect: true,
            },
        );
        assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Running)) == 1).await);
        h.stop();
        kill.store(true, Ordering::SeqCst);
        assert!(
            wait_for(|| h.is_finished()).await,
            "第 {round} 轮:监管任务应结束,实际 {:?}",
            seen.lock().unwrap()
        );
        let st = seen.lock().unwrap().clone();
        assert!(
            !st.iter().any(|s| matches!(s, TunnelState::Failed(_))),
            "第 {round} 轮:停止先到不得报 Failed,实际轨迹 {st:?}"
        );
        assert!(
            matches!(st.last(), Some(TunnelState::Stopped)),
            "第 {round} 轮:末状态应为 Stopped,实际轨迹 {st:?}"
        );
    }
}

/// F411:隧道每次尝试都经选路器 —— 第 1 条线路首跳拒绝连接时,落到第 2 条上线。
#[tokio::test]
async fn a_tunnel_falls_over_to_the_next_route_when_the_first_hop_is_dead() {
    use mullion_ssh::route_pick::{first_hop_key, RouteCand};
    // 先 bind 再 drop:端口确定没人听,连过去是拒绝连接。
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let mut live = dial_to(sshd).routes.remove(0);
    live.label = "备用".into();
    let mut a = live.plan.clone().unwrap();
    a.host = dead_addr.ip().to_string();
    a.port = dead_addr.port();
    let dead_cand = RouteCand {
        label: "直连".into(),
        key: first_hop_key(&a.hops, &a.host, a.port),
        plan: Ok(a),
    };
    let dial = TunnelDial {
        routes: vec![dead_cand, live],
        ..dial_to(sshd)
    };
    let (seen, on_state) = sink();
    let listener = mullion_ssh::tunnel::bind_listener(mullion_ssh::tunnel::bind_addr(false, 0))
        .await
        .unwrap();
    let _handle = spawn_tunnel(Forward::Dynamic { listener }, dial, on_state);
    let running = || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, TunnelState::Running))
    };
    assert!(
        wait_for(running).await,
        "第 1 条线路首跳已死,应落到第 2 条上线,轨迹: {:?}",
        seen.lock().unwrap()
    );
}
