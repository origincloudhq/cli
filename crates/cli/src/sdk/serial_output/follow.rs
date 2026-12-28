//! `--follow`: asking again from where the last answer ended, within the
//! rate limit, from one recording to the next.

use std::time::Duration;

use origincloud_compute::v1beta1::{GetInstanceSerialOutputRequest, InstanceSerialOutput};
use tokio::time::Instant;

use super::{read, visible, Form, Printer, Written, MESSAGE};
use crate::output::SerializableOutput;
use crate::sdk::runtime::{self, api_error, ReadClient};

/// The least between two requests: the service allows 60 a minute for an
/// instance, and others may read it too.
const BUSY: Duration = Duration::from_millis(1200);

/// The wait after an answer that brought nothing.
const IDLE: Duration = Duration::from_secs(2);

/// The wait after a refusal that may pass and names no wait of its own.
const RETRY: Duration = Duration::from_secs(5);

/// The exit status of a command stopped with Ctrl-C.
const INTERRUPTED: i32 = 130;

/// What is asked for next.
struct Cursor {
    request: GetInstanceSerialOutputRequest,
    /// The recording that has ended with nothing left, after which the next
    /// one is looked for.
    ended: Option<String>,
}

pub(super) async fn follow(
    client: &ReadClient,
    request: GetInstanceSerialOutputRequest,
    mut printer: Printer,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let cursor = Cursor {
        request,
        ended: None,
    };
    let status = tokio::select! {
        done = poll(client, cursor, &mut printer) => { done?; 0 }
        Ok(()) = tokio::signal::ctrl_c() => INTERRUPTED,
    };
    printer.finish()?;
    Ok(Box::new(Written(status)))
}

/// Reads until whoever reads standard output has gone, or a refusal that
/// won't pass.
async fn poll(
    client: &ReadClient,
    mut cursor: Cursor,
    printer: &mut Printer,
) -> anyhow::Result<()> {
    // Whether an answer has come: until then a refusal is the command's.
    let mut answered = false;
    let mut unavailable = false;
    while !printer.closed {
        let asked = Instant::now();
        let request = match &cursor.ended {
            // Which recording is the current one now: a byte of it says.
            Some(_) => GetInstanceSerialOutputRequest {
                name: cursor.request.name.clone(),
                max_bytes: 1,
                ..Default::default()
            },
            None => cursor.request.clone(),
        };
        let wait = match read(client, request).await {
            Ok(answer) => {
                answered = true;
                unavailable = false;
                take(&mut cursor, answer, printer)?
            }
            Err(e) if answered => match e.reason() {
                Some("RATE_LIMITED") => e.api().and_then(|a| a.retry_delay).unwrap_or(RETRY),
                Some("SERVICE_UNAVAILABLE") => {
                    if !std::mem::replace(&mut unavailable, true) {
                        eprintln!("Note: the instance's output can't be read now; trying again.");
                    }
                    e.api().and_then(|a| a.retry_delay).unwrap_or(RETRY)
                }
                // The recording being read has been dropped since.
                Some("NOT_FOUND")
                    if cursor.ended.is_none() && !cursor.request.recording.is_empty() =>
                {
                    eprintln!(
                        "Note: recording {} is no longer kept; what was left of it is missing.",
                        visible::one_line(&cursor.request.recording)
                    );
                    printer.finish()?;
                    cursor.request.recording.clear();
                    cursor.request.offset = Some(0);
                    BUSY
                }
                _ => return Err(api_error(e)),
            },
            Err(e) => return Err(api_error(e)),
        };
        tokio::time::sleep_until(asked + wait).await;
    }
    Ok(())
}

/// Prints what `answer` brought and moves `cursor` past it: how long to wait,
/// from when it was asked, before asking again.
fn take(
    cursor: &mut Cursor,
    mut answer: InstanceSerialOutput,
    printer: &mut Printer,
) -> anyhow::Result<Duration> {
    if let Some(ended) = &cursor.ended {
        // Still the same one: the instance hasn't started again.
        if answer.recording == *ended {
            return Ok(IDLE);
        }
        // There may have been one between the two, which comes first.
        let next = if answer.previous_recording.is_empty() || answer.previous_recording == *ended {
            answer.recording
        } else {
            answer.previous_recording
        };
        eprintln!(
            "Note: recording {} has ended; following {}.",
            visible::one_line(ended),
            visible::one_line(&next)
        );
        cursor.request.recording = next;
        cursor.request.offset = Some(0);
        cursor.ended = None;
        return Ok(BUSY);
    }

    // Bytes before the offset asked for have been printed already.
    let printed = cursor
        .request
        .offset
        .map_or(0, |offset| offset.saturating_sub(answer.start_offset));
    let printed = usize::try_from(printed)
        .unwrap_or(0)
        .min(answer.contents.len());
    answer.contents.drain(..printed);
    answer.start_offset += printed as i64;

    let news = !answer.contents.is_empty() || answer.truncated;
    if news {
        printer.note_truncated(&answer);
        if printer.form == Form::Json {
            let line = runtime::json(&answer, MESSAGE)?.to_json()?;
            printer.put(format!("{line}\n").as_bytes())?;
        } else {
            printer.write(&answer.contents)?;
        }
    }
    cursor.request.recording = answer.recording;
    cursor.request.offset = Some(
        answer
            .next_offset
            .max(cursor.request.offset.unwrap_or_default()),
    );
    if news {
        return Ok(BUSY);
    }
    if answer.end_time.is_some() {
        printer.finish()?;
        cursor.ended = Some(cursor.request.recording.clone());
    }
    Ok(IDLE)
}
