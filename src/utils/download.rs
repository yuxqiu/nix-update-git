//! Downloads over HTTP.

use std::io::Read;
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

/// How often a failed download is repeated, and the wait before the first
/// repetition, doubled for each further one: `RETRY_COUNT` and
/// `BACKOFF_FACTOR` of nixpkgs' `fetch-cargo-vendor-util.py`.
const RETRIES: u32 = 3;
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// How long to wait for a connection: the default of Nix's
/// `connect-timeout`. There is no limit on the answer, as `ureq` counts the
/// time the body takes against it.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Shared by every download, so the many files of a lockfile reuse
/// connections instead of each looking up and connecting to the same host.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .build()
        .into()
});

/// The file at `url`.
///
/// # Errors
///
/// Returns an error if [`download_if_found`] does or the server does not
/// have the file.
pub fn download(url: &str) -> Result<Vec<u8>> {
    download_if_found(url)?.ok_or_else(|| anyhow!("{url} does not exist"))
}

/// The file at `url`, or `None` when the server answers that it does not have
/// it (404). Any other failure is repeated `RETRIES` times; a refusal such as
/// 429, too many requests, says nothing about the file.
///
/// # Errors
///
/// Returns the last failure.
pub fn download_if_found(url: &str) -> Result<Option<Vec<u8>>> {
    let mut retry = 0;
    loop {
        match get(url) {
            Ok(body) => return Ok(Some(body)),
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(error) if retry == RETRIES => {
                return Err(error).with_context(|| format!("Failed to download {url}"));
            }
            Err(_) => sleep(FIRST_WAIT * 2_u32.pow(retry)),
        }
        retry += 1;
    }
}

fn get(url: &str) -> Result<Vec<u8>, ureq::Error> {
    let mut body = Vec::new();
    AGENT
        .get(url)
        .call()?
        .into_body()
        .into_reader()
        .read_to_end(&mut body)?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    /// The URL of a server that answers one request with each of `statuses`,
    /// every time with the body `body`.
    fn serve(statuses: &'static [&'static str]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        thread::spawn(move || {
            for status in statuses {
                let (mut stream, _) = listener.accept().unwrap();
                let request = BufReader::new(stream.try_clone().unwrap());
                let headers = request.lines().map(Result::unwrap);
                headers.take_while(|line| !line.is_empty()).for_each(drop);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody"
                )
                .unwrap();
            }
        });
        url
    }

    #[test]
    fn a_file_is_missing_only_when_the_server_says_so() {
        let limited = serve(&["429 Too Many Requests", "200 OK"]);
        assert_eq!(download_if_found(&limited).unwrap().unwrap(), b"body");
        let missing = serve(&["404 Not Found"]);
        assert!(download_if_found(&missing).unwrap().is_none());
    }
}
