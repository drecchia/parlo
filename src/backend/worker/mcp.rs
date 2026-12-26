//! Parlo (fork): what the MCP server asks the worker for itself, rather than
//! through the commands of the window's own views.

use tokio::sync::oneshot;

use super::Worker;
use crate::mcp::types::MAX_HITS;
use crate::model::Message;

impl Worker {
    /// Answers with a chat's `MAX_HITS` newest matches, and whether there are
    /// more.
    pub(super) fn mcp_search_chat(
        &self,
        chat: &str,
        query: &str,
        from: Option<i64>,
        until: Option<i64>,
        reply: oneshot::Sender<(Vec<Message>, bool)>,
    ) {
        // As `emit` does: until the locks are known, nothing private goes out.
        if !self.privacy_ready {
            return;
        }
        let found = self
            .archive
            .search_chat_messages(chat, query, from, until, MAX_HITS + 1);
        match found {
            Ok(mut messages) => {
                let truncated = messages.len() > MAX_HITS;
                messages.truncate(MAX_HITS);
                for message in &mut messages {
                    self.polish(message);
                }
                let _ = reply.send((messages, truncated));
            }
            Err(error) => log::warn!("could not search a chat for MCP: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::tests::message;
    use crate::backend::Command;
    use crate::model::Content;

    async fn search(
        worker: &mut Worker,
        from: Option<i64>,
        until: Option<i64>,
    ) -> Option<(Vec<Message>, bool)> {
        let (reply, answer) = oneshot::channel();
        worker
            .handle_command(Command::McpSearchChat {
                chat: "a".into(),
                query: "note".into(),
                from,
                until,
                reply,
            })
            .await;
        answer.await.ok()
    }

    #[tokio::test]
    async fn a_chat_is_searched_within_the_range_and_a_long_answer_is_cut() {
        let (mut worker, _events, _commands, _wa) = super::super::receipt_tests::worker();
        for (chat, count) in [("a", MAX_HITS as i64 + 1), ("b", 1)] {
            worker.archive.ensure_chat(chat, chat).unwrap();
            for at in 1..=count {
                let mut row = message(chat, &format!("{chat}{at}"), at, false);
                row.content = Content::text("a note");
                worker.archive.insert_message(&row, None).unwrap();
            }
        }

        let (hits, truncated) = search(&mut worker, None, None).await.unwrap();
        assert_eq!(hits.len(), MAX_HITS);
        assert!(truncated);
        assert!(hits.iter().all(|hit| hit.chat == "a"));

        let (hits, truncated) = search(&mut worker, Some(2), Some(4)).await.unwrap();
        let ids: Vec<_> = hits.iter().map(|hit| hit.id.as_str()).collect();
        assert_eq!(ids, ["a3", "a2"]);
        assert!(!truncated);

        // Until the locks are known, nothing private is told.
        worker.privacy_ready = false;
        assert!(search(&mut worker, None, None).await.is_none());
    }
}
