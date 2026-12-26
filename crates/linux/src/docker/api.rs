//! Talks to Docker the way its own command line does: HTTP over a socket.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};

use monitor_core::FailureCause;
use serde::{Deserialize, de::DeserializeOwned};

/// Far more than any answer, in bytes.
const LONGEST_ANSWER: u64 = 64 << 20;

pub(super) struct Api {
    pub(super) socket: PathBuf,
    /// How long it may take to answer.
    pub(super) timeout: Duration,
}

#[derive(Debug)]
pub(super) enum ApiError {
    Io(io::Error),
    /// It answered that it did not work.
    Refused {
        status: u16,
        message: String,
    },
    Malformed,
}

impl From<io::Error> for ApiError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ApiError> for FailureCause {
    fn from(error: ApiError) -> Self {
        match error {
            // What a timeout of a socket is called.
            ApiError::Io(error) if error.kind() == io::ErrorKind::WouldBlock => {
                Self::Other("Docker did not answer in time".into())
            }
            ApiError::Io(error) => error.into(),
            ApiError::Refused { message, .. } => Self::Other(message),
            ApiError::Malformed => Self::Malformed,
        }
    }
}

impl Api {
    pub(super) fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        let answer = self.send("GET", path, "")?;
        serde_json::from_str(&answer).map_err(|_| ApiError::Malformed)
    }

    /// Waits for the answer, so do not call it on the UI thread. `body` is JSON, or empty.
    ///
    /// The path has no version of the API, which means the latest one that this Docker has.
    pub(super) fn send(&self, method: &str, path: &str, body: &str) -> Result<String, ApiError> {
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;
        // With this version of HTTP, the answer comes in one piece and ends with the connection.
        let request = format!(
            "{method} {path} HTTP/1.0\r\nHost: docker\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes())?;
        let mut answer = String::new();
        stream.take(LONGEST_ANSWER).read_to_string(&mut answer)?;
        parse(&answer)
    }
}

/// The body of an answer.
fn parse(answer: &str) -> Result<String, ApiError> {
    #[derive(Deserialize)]
    struct Problem {
        message: String,
    }

    let (head, body) = answer.split_once("\r\n\r\n").ok_or(ApiError::Malformed)?;
    let status = head.split(' ').nth(1).and_then(|code| code.parse().ok());
    match status.ok_or(ApiError::Malformed)? {
        // The last one says that it already is as asked, such as stopped.
        200..300 | 304 => Ok(body.to_owned()),
        status => Err(ApiError::Refused {
            status,
            message: serde_json::from_str(body).map_or_else(
                |_| format!("Docker answered with status {status}"),
                |problem: Problem| problem.message,
            ),
        }),
    }
}

#[cfg(test)]
pub(super) mod testing {
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixListener,
        path::Path,
        sync::{Arc, Mutex},
        thread,
    };

    use super::*;

    /// The requests that a [`fake_docker`] got, such as "GET /images/json".
    pub(crate) type Requests = Arc<Mutex<Vec<String>>>;

    /// Answers each request with the status and the body that `answer` has for its first line,
    /// without the version. Runs until the test ends.
    pub(crate) fn fake_docker(
        folder: &Path,
        answer: impl Fn(&str) -> (u16, String) + Send + 'static,
    ) -> (Api, Requests) {
        let socket = folder.join("docker.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let requests = Requests::default();
        let seen = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut lines = Vec::new();
                while !lines.last().is_some_and(String::is_empty) {
                    let mut line = String::new();
                    stream.read_line(&mut line).unwrap();
                    lines.push(line.trim_end().to_owned());
                }
                let length = lines.iter().find_map(|line| {
                    let length = line.strip_prefix("Content-Length: ")?;
                    length.parse::<usize>().ok()
                });
                let mut body = vec![0; length.unwrap()];
                stream.read_exact(&mut body).unwrap();
                let request = lines[0].strip_suffix(" HTTP/1.0").unwrap();
                let (status, answer) = answer(request);
                let body = String::from_utf8(body).unwrap();
                let request = format!("{request} {body}").trim_end().to_owned();
                seen.lock().unwrap().push(request);
                let answer = format!("HTTP/1.0 {status} Status\r\nServer: fake\r\n\r\n{answer}");
                stream.get_mut().write_all(answer.as_bytes()).unwrap();
            }
        });
        let timeout = Duration::from_secs(5);
        (Api { socket, timeout }, requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_answers_and_refusals() {
        assert_eq!(parse("HTTP/1.0 200 OK\r\nA: b\r\n\r\n[]").unwrap(), "[]");
        assert_eq!(parse("HTTP/1.0 304 Not Modified\r\n\r\n").unwrap(), "");
        let cause = |answer| FailureCause::from(parse(answer).unwrap_err());
        assert_eq!(
            cause("HTTP/1.0 404 Not Found\r\n\r\n{\"message\":\"No such container: x\"}"),
            FailureCause::Other("No such container: x".into())
        );
        assert_eq!(
            cause("HTTP/1.0 502 Bad Gateway\r\n\r\n<html>"),
            FailureCause::Other("Docker answered with status 502".into())
        );
        assert_eq!(cause(""), FailureCause::Malformed);
        assert_eq!(cause("hello\r\n\r\n"), FailureCause::Malformed);
    }

    #[test]
    fn does_not_wait_forever() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("docker.sock");
        // Connects, but nobody answers.
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let timeout = Duration::from_millis(20);
        let error = Api { socket, timeout }.send("GET", "/", "").unwrap_err();
        assert_eq!(
            FailureCause::from(error),
            FailureCause::Other("Docker did not answer in time".into())
        );
    }
}
