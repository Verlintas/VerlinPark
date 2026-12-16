//! Bounded incremental SSE decoding for provider streams (PC-12).
//!
//! `eventsource_stream` accumulates an entire event (and lines) before the
//! adapter can inspect it. That lets a malicious or broken endpoint grow
//! memory without bound. This decoder enforces a byte cap on both a single
//! line and a complete event while chunks arrive, and fails closed with a
//! typed `ProviderError::Limit`.

use crate::ProviderError;

/// Maximum bytes for one SSE line (including `data:` prefix and newline).
pub(crate) const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
/// Maximum bytes for one complete SSE event frame.
pub(crate) const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct SseEvent {
    pub event: String,
    pub data: String,
}

fn parse_frame(frame: &[u8]) -> Result<Option<SseEvent>, ProviderError> {
    let text = std::str::from_utf8(frame)
        .map_err(|error| ProviderError::Parse(format!("invalid UTF-8 in SSE frame: {error}")))?;
    let mut event = String::new();
    let mut data_lines: Vec<&str> = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "event" => event = value.to_string(),
            "data" => data_lines.push(value),
            _ => {}
        }
    }
    if data_lines.is_empty() && event.is_empty() {
        return Ok(None);
    }
    if data_lines.is_empty() {
        // Event name without data is not dispatched by the SSE spec.
        return Ok(None);
    }
    Ok(Some(SseEvent {
        event: if event.is_empty() {
            "message".to_string()
        } else {
            event
        },
        data: data_lines.join("\n"),
    }))
}

/// Find the end of the first complete event in `pending`.
/// Returns `(frame_end, delimiter_len)`.
fn find_event_boundary(pending: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index < pending.len() {
        match pending[index] {
            b'\n' => {
                if index + 1 < pending.len() && pending[index + 1] == b'\n' {
                    return Some((index, 2));
                }
                if index + 2 < pending.len()
                    && pending[index + 1] == b'\r'
                    && pending[index + 2] == b'\n'
                {
                    return Some((index, 3));
                }
            }
            b'\r'
                if index + 3 < pending.len()
                    && pending[index + 1] == b'\n'
                    && pending[index + 2] == b'\r'
                    && pending[index + 3] == b'\n' =>
            {
                return Some((index, 4));
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Convert a reqwest response body into a bounded stream of SSE events.
/// The response is consumed with `chunk()` so at most one network chunk is
/// added beyond the configured event cap before the decoder errors.
pub(crate) fn bounded_sse_stream(
    mut response: reqwest::Response,
) -> impl futures_util::Stream<Item = Result<SseEvent, ProviderError>> + Send {
    async_stream::stream! {
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) => {
                    yield Err(ProviderError::from(error));
                    return;
                }
            };
            pending.extend_from_slice(&chunk);
            loop {
                if let Some((frame_end, delimiter_len)) = find_event_boundary(&pending) {
                    if frame_end > MAX_SSE_EVENT_BYTES {
                        yield Err(ProviderError::Limit(format!(
                            "SSE event exceeded {} bytes", MAX_SSE_EVENT_BYTES
                        )));
                        return;
                    }
                    let frame: Vec<u8> = pending[..frame_end].to_vec();
                    pending.drain(..frame_end + delimiter_len);
                    // Check individual line size inside the frame.
                    if frame
                        .split(|byte| *byte == b'\n')
                        .any(|line| line.len() > MAX_SSE_LINE_BYTES)
                    {
                        yield Err(ProviderError::Limit(format!(
                            "SSE line exceeded {} bytes", MAX_SSE_LINE_BYTES
                        )));
                        return;
                    }
                    match parse_frame(&frame) {
                        Ok(Some(event)) => yield Ok(event),
                        Ok(None) => {}
                        Err(error) => {
                            yield Err(error);
                            return;
                        }
                    }
                } else {
                    // No complete event yet. Bound both the total partial event
                    // and any unterminated line before waiting for more data.
                    if pending.len() > MAX_SSE_EVENT_BYTES {
                        yield Err(ProviderError::Limit(format!(
                            "SSE event exceeded {} bytes", MAX_SSE_EVENT_BYTES
                        )));
                        return;
                    }
                    let last_newline = pending.iter().rposition(|byte| *byte == b'\n');
                    let line_start = last_newline.map(|position| position + 1).unwrap_or(0);
                    if pending.len() - line_start > MAX_SSE_LINE_BYTES {
                        yield Err(ProviderError::Limit(format!(
                            "SSE line exceeded {} bytes", MAX_SSE_LINE_BYTES
                        )));
                        return;
                    }
                    break;
                }
            }
        }
        if !pending.is_empty() {
            if pending.len() > MAX_SSE_EVENT_BYTES {
                yield Err(ProviderError::Limit(format!(
                    "SSE event exceeded {} bytes", MAX_SSE_EVENT_BYTES
                )));
                return;
            }
            match parse_frame(&pending) {
                Ok(Some(event)) => yield Ok(event),
                Ok(None) => {}
                Err(error) => yield Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_detection_handles_lf_and_crlf() {
        assert_eq!(find_event_boundary(b"data: a\n\ndata: b"), Some((7, 2)));
        assert_eq!(find_event_boundary(b"data: a\r\n\r\ndata: b"), Some((7, 4)));
        assert_eq!(find_event_boundary(b"data: a\n"), None);
    }

    #[test]
    fn frame_parsing_joins_multiline_data() {
        let event = parse_frame(b"event: content_block_delta\ndata: line1\ndata: line2")
            .expect("parse")
            .expect("event");
        assert_eq!(event.event, "content_block_delta");
        assert_eq!(event.data, "line1\nline2");
    }
}
