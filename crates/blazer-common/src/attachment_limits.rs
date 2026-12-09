//! The size an attachment may have, and the body that carries it to the runner.
//!
//! One file travels twice, each time with a cap of its own: multipart into the
//! server (`POST /api/files/upload/{session_id}`) and base64 inside a JSON body
//! into the runner (`POST /workspace/{id}/put-file`). Base64 costs four bytes
//! per three, so a body limit equal to the file limit can never be reached by a
//! file the file limit allows — and a body limit below it refuses files the
//! upload took happily. The 08-12 case: a 3.8 MB wav was answered with a bare
//! «413 Payload Too Large» because axum's 2 MB default was the only limit on
//! the runner's route.
//!
//! Both numbers live here so the upload route and the push to the runner cannot
//! drift: the server's `DefaultBodyLimit` for attachments is
//! [`MAX_ATTACHMENT_BYTES`], and the runner's is [`PUT_FILE_BODY_LIMIT`], which
//! is the first one in base64.

use crate::image_limits::human_bytes;

/// Heaviest attachment the server takes on upload. The same 128 MB as the OCR
/// endpoint, which is what a person's PDF, dataset or recording is measured
/// against.
pub const MAX_ATTACHMENT_BYTES: usize = 128 * 1024 * 1024;

/// Room for the JSON around a `put-file` body — `workspace_id`, `file_name`,
/// quoting — on top of one attachment that fills [`MAX_ATTACHMENT_BYTES`].
pub const PUT_FILE_ENVELOPE_BYTES: usize = 1024 * 1024;

/// Length of `bytes` once base64-encoded, padded.
pub const fn base64_len(bytes: usize) -> usize {
    ((bytes + 2) / 3) * 4
}

/// Heaviest `put-file` body: the heaviest attachment, base64, plus the envelope.
pub const PUT_FILE_BODY_LIMIT: usize = base64_len(MAX_ATTACHMENT_BYTES) + PUT_FILE_ENVELOPE_BYTES;

/// The attachment that fits in a body of `body_bytes` once base64 takes its
/// share. This is the number a refused caller is told, because the limit it
/// broke is the body's, not its file's.
pub fn attachment_that_fits(body_bytes: usize) -> usize {
    (body_bytes.saturating_sub(PUT_FILE_ENVELOPE_BYTES) / 4) * 3
}

/// What a caller reads when one push is over the cap: how much was sent, what
/// the cap is, and how much file one push holds. «413», on its own, was the
/// whole answer before 08-12.
pub fn put_file_too_large(sent: Option<usize>, limit: usize) -> String {
    let fits = attachment_that_fits(limit);
    let sent = match sent {
        Some(bytes) => format!(
            "{} bytes ({}) sent",
            bytes,
            human_bytes(bytes as u64)
        ),
        // A streamed body that declares no length: it was cut at the cap.
        None => "the body was cut before its end".to_string(),
    };
    format!(
        "put-file body too large: {sent}, limit {} bytes ({}). The attachment travels \
         base64-encoded (four bytes per three), so one push holds at most {} of file.",
        limit,
        human_bytes(limit as u64),
        human_bytes(fits as u64),
    )
}

/// What the server tells the model when the attachment cannot be pushed at all:
/// which file, how heavy it is, and the cap it broke.
pub fn attachment_too_large(file_name: &str, bytes: usize) -> String {
    format!(
        "'{file_name}' is {} bytes ({}) and the biggest attachment one workspace push carries \
         is {} bytes ({}) — the same cap the upload takes. It was not copied into the workspace.",
        bytes,
        human_bytes(bytes as u64),
        MAX_ATTACHMENT_BYTES,
        human_bytes(MAX_ATTACHMENT_BYTES as u64),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The case that started this: a 3.8 MB wav is past axum's 2 MB default
    /// before it is a problem for anything else.
    #[test]
    fn a_three_point_eight_megabyte_file_is_past_the_two_megabyte_default() {
        assert!(base64_len(3_800_000) > 2 * 1024 * 1024);
    }

    /// The runner's cap has to hold the heaviest file the upload accepts, or
    /// the two limits disagree and the push refuses what the upload took.
    #[test]
    fn the_push_holds_the_heaviest_attachment_the_upload_takes() {
        assert!(PUT_FILE_BODY_LIMIT >= base64_len(MAX_ATTACHMENT_BYTES));
        assert!(
            attachment_that_fits(PUT_FILE_BODY_LIMIT) >= MAX_ATTACHMENT_BYTES,
            "a full-size attachment must fit in a full-size body"
        );
    }

    /// A refusal names the size that was sent and the limit it broke: «413» on
    /// its own is not something a model or a person can act on.
    #[test]
    fn the_refusal_names_the_size_and_the_limit() {
        let message = put_file_too_large(Some(4096), 1024);
        assert!(message.contains("4096"), "{message}");
        assert!(message.contains("1024"), "{message}");
        // And how much file one push would have carried.
        assert!(message.contains("of file"), "{message}");
    }

    /// A streamed body with no declared length still gets a sentence, not an
    /// empty string.
    #[test]
    fn a_cut_stream_still_gets_a_sentence() {
        let message = put_file_too_large(None, 1024);
        assert!(message.contains("1024"), "{message}");
        assert!(message.contains("put-file body too large"), "{message}");
    }

    #[test]
    fn an_attachment_over_the_upload_cap_says_its_size_and_the_cap() {
        let message = attachment_too_large("reunion.wav", 130 * 1024 * 1024);
        assert!(message.contains("reunion.wav"), "{message}");
        assert!(message.contains("130.0 MB"), "{message}");
        assert!(message.contains("128.0 MB"), "{message}");
    }
}
