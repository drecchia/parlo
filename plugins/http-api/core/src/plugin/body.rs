//! Reads what a client sends, piece by piece. A file goes on to the host as it
//! comes, and never through the plugin's memory as a whole.
//!
//! A body is read to its end also when it is refused before: a client that
//! still writes would lose the answer.

use futures_channel::oneshot;
use parlo_plugin_types::{Created, Error, NewBlob, code};

use super::{Core, read, reply};
use crate::answer::Refused;
use crate::form::{Form, NewMessage, Upload, Value, check};
use crate::host::{HostCall, Reply};
use crate::multipart::{self, Event, Head, Parser};

/// A text of the longest size, with every character written as an escape, is
/// about a tenth of this.
const JSON_LIMIT: usize = 4 * 1024 * 1024;

/// A file on its way to the host.
struct Sending {
    file: u64,
    name: String,
    mime: String,
    created: oneshot::Receiver<Result<Reply, Error>>,
    /// The host stopped reading: `created` says why.
    stopped: bool,
}

/// The part of a form that is being read.
enum Part {
    Field(String, Value),
    File(Sending),
    /// The request is refused already.
    Skipped,
}

impl Core {
    /// The account a request names, and its message.
    pub(super) async fn read_message(
        &self,
        cause: &str,
        content_type: &str,
    ) -> Result<(Option<String>, NewMessage), Refused> {
        let is_json = content_type
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"));
        let (form, failed) = if let Some(boundary) = multipart::boundary(content_type) {
            self.read_form(cause, &boundary).await?
        } else if is_json {
            let body = self.read_json(cause).await?;
            (Form::of_json(&body).map_err(Refused::Invalid)?, None)
        } else {
            self.drain(cause).await?;
            return Err(Refused::ContentType);
        };
        let checked = check(form).map_err(Refused::Invalid)?;
        // Only now: what is wrong with the request itself is said first.
        match failed {
            Some(error) if error.code == code::FULL => Err(Refused::UploadsFull),
            Some(error) => Err(match Refused::of(&error) {
                Refused::Storage => Refused::NotStored,
                other => other,
            }),
            None => Ok(checked),
        }
    }

    /// The form, and why its file could not be kept if it could not.
    async fn read_form(
        &self,
        cause: &str,
        boundary: &str,
    ) -> Result<(Form, Option<Error>), Refused> {
        let mut parser = Parser::new(boundary);
        let mut form = Form::default();
        let mut refused: Option<String> = None;
        let mut failed = None;
        let mut part = Part::Skipped;
        loop {
            let bytes = match self.read_body(cause).await {
                Ok(bytes) => bytes,
                Err(left) => {
                    if let Part::File(sending) = &part {
                        self.end_file(sending).await;
                    }
                    return Err(left);
                }
            };
            let ended = bytes.is_empty();
            if ended {
                parser.end();
            } else {
                parser.push(&bytes);
            }
            loop {
                let event = match parser.next() {
                    Ok(Some(event)) => event,
                    Ok(None) => break,
                    Err(problem) => {
                        if let Part::File(sending) = part {
                            self.end_file(&sending).await;
                        }
                        if !ended {
                            self.drain(cause).await?;
                        }
                        return Err(Refused::Invalid(problem.to_owned()));
                    }
                };
                match event {
                    Event::Part(head) => {
                        part = if refused.is_some() {
                            Part::Skipped
                        } else if head.name == "file" {
                            if form.file.is_some() || failed.is_some() {
                                refused = Some("Send one file per message.".to_owned());
                                Part::Skipped
                            } else {
                                Part::File(self.begin_file(head))
                            }
                        } else if let Err(problem) = form.slot(&head.name) {
                            refused = Some(problem);
                            Part::Skipped
                        } else {
                            Part::Field(head.name, Value::default())
                        };
                    }
                    Event::Data(bytes) => match &mut part {
                        Part::Field(_, value) => value.push(bytes),
                        Part::File(sending) if !sending.stopped => {
                            let write = HostCall::WriteFile {
                                file: sending.file,
                                bytes: bytes.to_vec(),
                            };
                            sending.stopped = self.call::<()>(write).await.is_err();
                        }
                        Part::File(_) | Part::Skipped => {}
                    },
                    Event::End => match std::mem::replace(&mut part, Part::Skipped) {
                        Part::Field(name, value) => match (form.slot(&name), value.text()) {
                            (Ok(slot), Some(text)) => *slot = Some(text),
                            _ => refused = Some(format!("`{name}` is not UTF-8.")),
                        },
                        Part::File(sending) => {
                            self.end_file(&sending).await;
                            let created: Result<Created, Error> = read(sending.created).await;
                            // One that could not be kept counts as there, so
                            // that the rest is still looked at.
                            let (blob, size) = match created {
                                Ok(created) => (created.blob, created.size),
                                Err(error) => {
                                    failed = Some(error);
                                    (String::new(), 1)
                                }
                            };
                            form.file = Some(Upload {
                                name: sending.name,
                                mime: sending.mime,
                                size,
                                blob,
                            });
                        }
                        Part::Skipped => {}
                    },
                }
            }
            if ended {
                break;
            }
        }
        match refused {
            Some(problem) => Err(Refused::Invalid(problem)),
            None => Ok((form, failed)),
        }
    }

    fn begin_file(&self, head: Head) -> Sending {
        let (name, mime) = Upload::named(head);
        self.files.set(self.files.get() + 1);
        let file = self.files.get();
        let created = self.ask(HostCall::MediaCreate {
            file,
            blob: NewBlob {
                name: Some(name.clone()),
                mime: Some(mime.clone()),
            },
        });
        Sending {
            file,
            name,
            mime,
            created,
            stopped: false,
        }
    }

    async fn end_file(&self, sending: &Sending) {
        let end = HostCall::EndFile { file: sending.file };
        // What became of the file is the answer to its creation.
        let _ = self.call::<()>(end).await;
    }

    async fn read_json(&self, cause: &str) -> Result<Vec<u8>, Refused> {
        let mut body = Vec::new();
        loop {
            let bytes = self.read_body(cause).await?;
            if bytes.is_empty() {
                return Ok(body);
            }
            if body.len() + bytes.len() > JSON_LIMIT {
                drop(body);
                self.drain(cause).await?;
                let most = JSON_LIMIT / 1024 / 1024;
                return Err(Refused::Invalid(format!(
                    "The JSON body is over {most} MiB."
                )));
            }
            body.extend_from_slice(&bytes);
        }
    }

    async fn drain(&self, cause: &str) -> Result<(), Refused> {
        while !self.read_body(cause).await?.is_empty() {}
        Ok(())
    }

    /// The next bytes, none at the end. An error is a client that left, or a
    /// body over the limit, which the host answers.
    async fn read_body(&self, cause: &str) -> Result<Vec<u8>, Refused> {
        let call = HostCall::ReadBody {
            cause: cause.to_owned(),
        };
        match reply(self.ask(call)).await {
            Ok(Reply::Bytes(bytes)) => Ok(bytes),
            Ok(Reply::Json(_)) | Err(_) => Err(Refused::Unavailable),
        }
    }
}
