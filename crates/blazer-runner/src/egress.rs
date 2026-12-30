//! The one way out for whatever runs a model's decisions: an HTTP proxy that
//! only reaches the public internet.
//!
//! The commands of an agent and the browser that opens pages live in a network
//! with no route outside. This process is on both sides, and
//! `blazer_common::public_net` says which addresses it dials. Ignoring the
//! proxy variables gets a program nowhere, which is why the rule is here and
//! not in each tool.
//!
//! `CONNECT` is accepted to any port, so SSH to a public host works (`dial` is
//! its `ProxyCommand`). A destination at home is refused unless the operator
//! wrote it down in `BLAZER_EGRESS_ALLOW`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_HEAD: usize = 32 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(15);
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECTIONS: usize = 512;

/// Destinations at home the operator opened by name: `host:port`, separated by
/// commas. The host has to be asked for exactly as it is written here.
#[derive(Debug, Default, Clone)]
pub struct Allowed(Vec<(String, u16)>);

impl Allowed {
    pub fn parse(raw: &str) -> Result<Self> {
        raw.split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                split_host_port(entry, None)
                    .with_context(|| format!("BLAZER_EGRESS_ALLOW: «{entry}» is not host:port"))
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    fn has(&self, host: &str, port: u16) -> bool {
        self.0.iter().any(|(h, p)| h == host && *p == port)
    }
}

/// `host:port`, `[v6]:port`, or a bare host when there is a default port.
fn split_host_port(raw: &str, default: Option<u16>) -> Result<(String, u16)> {
    let (host, port) = match raw.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
            (host, port.parse().map_err(|_| anyhow!("bad port in «{raw}»"))?)
        }
        _ => (raw, default.ok_or_else(|| anyhow!("no port in «{raw}»"))?),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '@' || c == '/') {
        bail!("bad host in «{raw}»");
    }
    Ok((host.to_ascii_lowercase(), port))
}

/// Connect to `host`, to an address that has just been judged and no other.
async fn connect(host: &str, port: u16, allowed: &Allowed) -> std::io::Result<TcpStream> {
    let found: Vec<SocketAddr> = if allowed.has(host, port) {
        tokio::net::lookup_host((host, port)).await?.collect()
    } else {
        blazer_common::public_net::resolve_public(host, port).await?
    };
    tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(&found[..]))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

/// `blazer-runner egress`
pub async fn serve() -> Result<()> {
    let allowed = Allowed::parse(&std::env::var("BLAZER_EGRESS_ALLOW").unwrap_or_default())?;
    let port: u16 = match std::env::var("BLAZER_EGRESS_PORT") {
        Ok(port) => port.parse().context("BLAZER_EGRESS_PORT")?,
        Err(_) => 3128,
    };
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    tracing::info!(port, opened_at_home = ?allowed.0, "egress listening");
    serve_on(listener, allowed).await
}

async fn serve_on(listener: TcpListener, allowed: Allowed) -> Result<()> {
    let allowed = Arc::new(allowed);
    let room = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        let permit = Arc::clone(&room).acquire_owned().await?;
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let allowed = Arc::clone(&allowed);
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = handle(stream, &allowed).await {
                tracing::debug!("connection ended: {error:#}");
            }
        });
    }
}

/// The request head and whatever came after it in the same reads.
async fn read_head(stream: &mut TcpStream) -> Result<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok((String::from_utf8(buffer)?, rest));
        }
        if buffer.len() > MAX_HEAD {
            bail!("request head too large");
        }
        if stream.read_buf(&mut buffer).await? == 0 {
            bail!("closed before a full request");
        }
    }
}

async fn answer(stream: &mut TcpStream, status: &str, text: &str) -> Result<()> {
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
    stream.write_all(answer.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

async fn handle(mut client: TcpStream, allowed: &Allowed) -> Result<()> {
    let (head, rest) = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client)).await??;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(_), None) =
        (first.next(), first.next(), first.next(), first.next())
    else {
        return answer(&mut client, "400 Bad Request", "bad request line\n").await;
    };
    if method == "GET" && target == "/health" {
        return answer(&mut client, "200 OK", "ok\n").await;
    }

    let tunnel = method == "CONNECT";
    let parsed = if tunnel {
        split_host_port(target, None).map(|(host, port)| (host, port, String::new()))
    } else {
        // `GET http://host/path`: the server on the other side expects the path.
        target
            .strip_prefix("http://")
            .ok_or_else(|| anyhow!("only http:// and CONNECT"))
            .and_then(|after| {
                let cut = after.find(['/', '?']).unwrap_or(after.len());
                let (host, port) = split_host_port(&after[..cut], Some(80))?;
                let path = &after[cut..];
                let slash = if path.starts_with('/') { "" } else { "/" };
                Ok((host, port, format!("{slash}{path}")))
            })
    };
    let (host, port, path) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            return answer(&mut client, "400 Bad Request", &format!("{error:#}\n")).await
        }
    };

    let mut upstream = match connect(&host, port, allowed).await {
        Ok(upstream) => upstream,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            tracing::warn!(%host, port, "refused: not a public address");
            let text = format!(
                "Blazer: {host}:{port} is not on the public internet, so nothing here may reach \
                 it. Whoever runs this server can open it by adding {host}:{port} to \
                 BLAZER_EGRESS_ALLOW.\n"
            );
            return answer(&mut client, "403 Closed-by-Blazer-egress", &text).await;
        }
        Err(error) => {
            let text = format!("could not reach {host}:{port}: {error}\n");
            return answer(&mut client, "502 Bad Gateway", &text).await;
        }
    };

    if tunnel {
        client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    } else {
        // One request per connection: the next one may be for another host.
        let mut request = format!("{method} {path} HTTP/1.1\r\n");
        for line in lines.take_while(|line| !line.is_empty()) {
            let name = line.split(':').next().unwrap_or_default().to_ascii_lowercase();
            if !matches!(name.as_str(), "connection" | "keep-alive") && !name.starts_with("proxy-") {
                request.push_str(line);
                request.push_str("\r\n");
            }
        }
        request.push_str("connection: close\r\n\r\n");
        upstream.write_all(request.as_bytes()).await?;
    }
    upstream.write_all(&rest).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// `blazer-runner dial <host> <port>`: stdin and stdout joined to a
/// destination, through the proxy of the environment when there is one. It is
/// what `ssh` runs as its `ProxyCommand`.
pub async fn dial(args: &[String]) -> Result<()> {
    let [host, port] = args else {
        bail!("usage: blazer-runner dial <host> <port>");
    };
    let port: u16 = port.parse().context("port")?;
    let proxy = ["HTTPS_PROXY", "https_proxy"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
    let (mut stream, early) = match proxy {
        Some(proxy) => through(&proxy, host, port).await?,
        None => (TcpStream::connect((host.as_str(), port)).await?, Vec::new()),
    };
    let mut out = tokio::io::stdout();
    out.write_all(&early).await?;
    out.flush().await?;
    let (mut from, mut to) = stream.split();
    let send = async {
        tokio::io::copy(&mut tokio::io::stdin(), &mut to).await?;
        to.shutdown().await
    };
    let receive = async {
        let mut buffer = vec![0; 16 * 1024];
        loop {
            let read = from.read(&mut buffer).await?;
            if read == 0 {
                return Ok::<_, std::io::Error>(());
            }
            out.write_all(&buffer[..read]).await?;
            out.flush().await?;
        }
    };
    tokio::pin!(send, receive);
    // The other side closing ends it; our own end of input does not.
    tokio::select! {
        done = &mut receive => done?,
        sent = &mut send => { sent?; receive.await? }
    }
    // A blocked read of stdin would keep the runtime alive.
    std::process::exit(0)
}

async fn through(proxy: &str, host: &str, port: u16) -> Result<(TcpStream, Vec<u8>)> {
    let address = proxy.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(address)
        .await
        .with_context(|| format!("proxy {address}"))?;
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    stream
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nhost: {target}\r\n\r\n").as_bytes())
        .await?;
    let (head, mut rest) = read_head(&mut stream).await?;
    if head.split(' ').nth(1) != Some("200") {
        stream.read_to_end(&mut rest).await?;
        bail!("{}", String::from_utf8_lossy(&rest).trim());
    }
    Ok((stream, rest))
}

/// `blazer-runner egress-check <host:port>…`: dial each one directly and fail
/// if any opens. A deployment runs it from inside the closed network, so the
/// day somebody gives that network a way out the deployment says so.
pub async fn check_closed(targets: &[String]) -> Result<()> {
    if targets.is_empty() {
        bail!("usage: blazer-runner egress-check <host:port>…");
    }
    let mut open = Vec::new();
    for target in targets {
        let (host, port) = split_host_port(target, None)?;
        let dial = TcpStream::connect((host.as_str(), port));
        if matches!(tokio::time::timeout(Duration::from_secs(3), dial).await, Ok(Ok(_))) {
            open.push(target.as_str());
        }
    }
    if !open.is_empty() {
        bail!("reachable without going through the egress: {}", open.join(", "));
    }
    println!("closed: {}", targets.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn proxy(allowed: &str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve_on(listener, Allowed::parse(allowed).unwrap()));
        address
    }

    /// A server at home that echoes the head it got.
    async fn home() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (head, _) = read_head(&mut stream).await.unwrap();
                    answer(&mut stream, "200 OK", &head).await.unwrap();
                });
            }
        });
        address
    }

    async fn ask(proxy: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(proxy).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn a_destination_at_home_is_closed_and_says_how_to_open_it() {
        let (proxy, home) = (proxy("").await, home().await);
        for request in [
            format!("CONNECT {home} HTTP/1.1\r\n\r\n"),
            format!("CONNECT localhost:{} HTTP/1.1\r\n\r\n", home.port()),
            format!("GET http://{home}/x HTTP/1.1\r\n\r\n"),
            "CONNECT [::1]:22 HTTP/1.1\r\n\r\n".to_string(),
        ] {
            let answer = ask(proxy, &request).await;
            assert!(answer.starts_with("HTTP/1.1 403 "), "{request}: {answer}");
            assert!(answer.contains("BLAZER_EGRESS_ALLOW"), "{answer}");
        }
    }

    #[tokio::test]
    async fn what_the_operator_wrote_down_is_open_and_nothing_else() {
        let (open, closed) = (home().await, home().await);
        let proxy = proxy(&format!(" {open} ,")).await;
        let (mut stream, rest) =
            through(&proxy.to_string(), &open.ip().to_string(), open.port()).await.unwrap();
        assert!(rest.is_empty());
        stream.write_all(b"GET /tunnel HTTP/1.1\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        assert!(answer.contains("GET /tunnel"), "{answer}");

        let refused = through(&proxy.to_string(), "127.0.0.1", closed.port()).await;
        assert!(refused.unwrap_err().to_string().contains("public internet"));
    }

    #[tokio::test]
    async fn a_plain_request_arrives_as_the_server_expects_it() {
        let home = home().await;
        let proxy = proxy(&home.to_string()).await;
        let answer = ask(
            proxy,
            &format!(
                "GET http://{home}/a?b=1 HTTP/1.1\r\nHost: {home}\r\nProxy-Authorization: x\r\n\
                 Proxy-Connection: keep-alive\r\nConnection: keep-alive\r\n\r\n"
            ),
        )
        .await;
        assert!(answer.contains("GET /a?b=1 HTTP/1.1\r\n"), "{answer}");
        assert!(answer.contains(&format!("Host: {home}")), "{answer}");
        assert!(!answer.to_lowercase().contains("proxy-"), "{answer}");
        assert!(!answer.contains("keep-alive"), "{answer}");
    }

    #[test]
    fn addresses_are_read_strictly() {
        assert_eq!(split_host_port("NAS.local.:22", None).unwrap(), ("nas.local".into(), 22));
        assert_eq!(split_host_port("[::1]:80", None).unwrap(), ("::1".into(), 80));
        assert_eq!(split_host_port("example.com", Some(80)).unwrap().1, 80);
        for bad in ["nas", ":22", "a@b:22", "a b:22", "h:99999", "::1:22"] {
            assert!(split_host_port(bad, None).is_err(), "{bad}");
        }
        assert!(Allowed::parse("nas:22,nope").is_err(), "a typo is said, not ignored");
    }

    #[tokio::test]
    async fn the_check_fails_when_something_is_reachable() {
        let home = home().await.to_string();
        assert!(check_closed(&[home]).await.is_err());
        let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        assert!(check_closed(&[gone.to_string()]).await.is_ok());
    }
}
