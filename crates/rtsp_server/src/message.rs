//! Reads requests and writes responses.
//!
//! AirPlay speaks RTSP/1.0 and HTTP/1.1 on the same port. Both look alike: a
//! first line, headers, a blank line, and a body of `Content-Length` bytes.

/// Longest accepted first line plus headers.
const MAX_HEAD: usize = 16 * 1024;
/// Longest accepted body. Album art is the largest legitimate one.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// Why the bytes are not a request. The connection cannot continue after this,
/// because nobody knows where the next request starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The first line or a header is not valid.
    #[error("malformed request")]
    Malformed,
    /// The request is larger than any legitimate one.
    #[error("request too large")]
    TooLarge,
}

/// The protocol of a request, which the response has to repeat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// `RTSP/1.0`, used for pairing and mirroring.
    Rtsp,
    /// `HTTP/1.1`, used for playing videos by URL.
    Http,
}

/// One complete request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// `GET`, `POST`, `SETUP` and so on.
    pub method: String,
    /// `/info`, or `rtsp://<address>/<session>` for the RTSP methods.
    pub path: String,
    /// The protocol to answer in.
    pub protocol: Protocol,
    headers: Vec<(String, String)>,
    /// The body; empty if there is none.
    pub body: Vec<u8>,
}

impl Request {
    /// Takes the first complete request out of `buffer`. Returns `None` if more
    /// bytes have to arrive first.
    pub fn take_from(buffer: &mut Vec<u8>) -> Result<Option<Self>, ParseError> {
        let Some(head_length) = buffer.windows(4).position(|w| w == b"\r\n\r\n") else {
            return if buffer.len() > MAX_HEAD {
                Err(ParseError::TooLarge)
            } else {
                Ok(None)
            };
        };
        if head_length > MAX_HEAD {
            return Err(ParseError::TooLarge);
        }
        let head =
            std::str::from_utf8(&buffer[..head_length]).map_err(|_| ParseError::Malformed)?;
        let mut lines = head.split("\r\n");

        let first_line = lines.next().unwrap_or_default();
        let mut words = first_line.split(' ');
        let (Some(method), Some(path), Some(protocol), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            return Err(ParseError::Malformed);
        };
        let protocol = match protocol {
            "RTSP/1.0" => Protocol::Rtsp,
            "HTTP/1.1" => Protocol::Http,
            _ => return Err(ParseError::Malformed),
        };
        let headers = lines
            .map(|line| {
                let (name, value) = line.split_once(':')?;
                Some((name.to_owned(), value.trim().to_owned()))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(ParseError::Malformed)?;

        let mut request = Self {
            method: method.to_owned(),
            path: path.to_owned(),
            protocol,
            headers,
            body: Vec::new(),
        };
        let body_length = match request.header("Content-Length") {
            Some(text) => text.parse().map_err(|_| ParseError::Malformed)?,
            None => 0,
        };
        if body_length > MAX_BODY {
            return Err(ParseError::TooLarge);
        }
        let body_start = head_length + 4;
        if buffer.len() < body_start + body_length {
            return Ok(None);
        }
        request.body = buffer[body_start..body_start + body_length].to_vec();
        buffer.drain(..body_start + body_length);
        Ok(Some(request))
    }

    /// A header's value. Names are not case-sensitive.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The answer to one [`Request`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// Status code, such as 200.
    pub status: u16,
    headers: Vec<(&'static str, String)>,
    /// The body; empty if there is none.
    pub body: Vec<u8>,
}

impl Response {
    /// A response with neither body nor extra headers.
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// `200 OK` with a body.
    pub fn with_body(content_type: &str, body: Vec<u8>) -> Self {
        let mut response = Self::new(200).header("Content-Type", content_type);
        response.body = body;
        response
    }

    /// Adds a header.
    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// The bytes to send in reply to `request`.
    pub fn encode(&self, request: &Request) -> Vec<u8> {
        let protocol = match request.protocol {
            Protocol::Rtsp => "RTSP/1.0",
            Protocol::Http => "HTTP/1.1",
        };
        let mut head = format!("{protocol} {} {}\r\n", self.status, reason(self.status));
        // RTSP numbers its requests, and each answer repeats the number. Parsing
        // it keeps arbitrary text from the network out of the response.
        if let Some(sequence) = request.header("CSeq").and_then(|v| v.parse::<u32>().ok()) {
            head += &format!("CSeq: {sequence}\r\n");
        }
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        head += &format!("Content-Length: {}\r\n\r\n", self.body.len());
        [head.as_bytes(), &self.body].concat()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        455 => "Method Not Valid in This State",
        501 => "Not Implemented",
        _ => "Internal Server Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_the_whole_request() {
        let bytes =
            b"POST /pair-setup RTSP/1.0\r\ncontent-length: 4\r\nCSeq: 7\r\n\r\n\x00\r\n\xFF";
        for length in 0..bytes.len() {
            let mut part = bytes[..length].to_vec();
            assert_eq!(Request::take_from(&mut part), Ok(None));
            assert_eq!(part.len(), length, "an incomplete request must stay");
        }
        let request = Request::take_from(&mut bytes.to_vec()).unwrap().unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/pair-setup");
        assert_eq!(request.header("CSEQ"), Some("7"));
        assert_eq!(request.body, b"\x00\r\n\xFF");
    }

    #[test]
    fn takes_back_to_back_requests_one_at_a_time() {
        let mut buffer = b"GET /info RTSP/1.0\r\n\r\nRECORD rtsp://x/1 RTSP/1.0\r\n\r\n".to_vec();
        let mut next = || Request::take_from(&mut buffer).unwrap();
        assert_eq!(next().unwrap().method, "GET");
        assert_eq!(next().unwrap().method, "RECORD");
        assert_eq!(next(), None);
    }

    #[test]
    fn rejects_garbage_and_oversized_requests() {
        for (bytes, error) in [
            (b"hello\r\n\r\n".to_vec(), ParseError::Malformed),
            (b"GET / SMTP/1.0\r\n\r\n".to_vec(), ParseError::Malformed),
            (
                b"GET / RTSP/1.0\r\nbad\r\n\r\n".to_vec(),
                ParseError::Malformed,
            ),
            (
                b"GET / RTSP/1.0\r\nContent-Length: -1\r\n\r\n".to_vec(),
                ParseError::Malformed,
            ),
            (
                b"GET / RTSP/1.0\r\nContent-Length: 99999999\r\n\r\n".to_vec(),
                ParseError::TooLarge,
            ),
            (vec![b'a'; MAX_HEAD + 1], ParseError::TooLarge),
        ] {
            assert_eq!(Request::take_from(&mut bytes.clone()), Err(error));
        }
    }

    #[test]
    fn response_repeats_protocol_and_sequence() {
        let mut bytes = b"GET /info RTSP/1.0\r\nCSeq: 3\r\n\r\n".to_vec();
        let request = Request::take_from(&mut bytes).unwrap().unwrap();
        assert_eq!(
            Response::new(501).encode(&request),
            b"RTSP/1.0 501 Not Implemented\r\nCSeq: 3\r\nContent-Length: 0\r\n\r\n"
        );
    }
}
