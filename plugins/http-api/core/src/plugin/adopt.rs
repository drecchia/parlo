//! Takes over the jobs of the HTTP API that was part of Parlo. The host made
//! their sends, each with the job's id as its token; the ids and the keys are
//! filed here, so that a client finds its messages and a repeated request sends
//! nothing.

use std::collections::BTreeMap;

use parlo_plugin_types::{Error, LegacyRows, ReadLegacy, code};
use serde::Deserialize;

use super::Core;
use crate::form::Kind;
use crate::host::HostCall;
use crate::job::Job;

const ITEM: &str = "http-api.jobs";

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Row {
    account: String,
    id: String,
    chat: String,
    #[serde(rename = "type")]
    kind: Kind,
    #[serde(default)]
    key: Option<String>,
    created_at: i64,
}

impl Core {
    /// Takes over what every account had, as they open, and says so.
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        if let Some(skipped) = self.read_older(None).await? {
            self.call::<()>(HostCall::LegacyFinish { skipped }).await?;
        }
        Ok(())
    }

    /// Before the first request for an account is answered: a program may ask
    /// again with an older key, and its message is the host's already.
    pub(super) async fn file_older(&self, account: &str) -> Result<(), Error> {
        let _turn = self.filing.turn().await;
        if !self.filed.borrow().contains(account) {
            self.read_older(Some(account)).await?;
            self.filed.borrow_mut().insert(account.to_owned());
        }
        Ok(())
    }

    /// Files the jobs of an account, or of all. Gives whether some could not be
    /// read, or nothing when nothing is left to take over.
    async fn read_older(&self, account: Option<&str>) -> Result<Option<bool>, Error> {
        let mut skipped = false;
        let mut cursor = None;
        loop {
            let asked = HostCall::LegacyRead(ReadLegacy {
                item: ITEM.to_owned(),
                account: account.map(str::to_owned),
                cursor,
            });
            let page: LegacyRows = match self.call(asked).await {
                // Nothing is left to take over, or it is not for this one.
                Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(None),
                page => page?,
            };
            let mut jobs: BTreeMap<String, Vec<(String, Job)>> = BTreeMap::new();
            for row in page.rows {
                let Ok(row) = serde_json::from_value::<Row>(row) else {
                    skipped = true;
                    continue;
                };
                let job = Job {
                    to: row.chat,
                    kind: row.kind,
                    key: row.key,
                    size: 0,
                    created_at: row.created_at,
                    number: 0,
                    unsent: None,
                    end: None,
                };
                jobs.entry(row.account).or_default().push((row.id, job));
            }
            for (account, jobs) in jobs {
                self.file(&account, &jobs).await?;
                // They count from now on.
                self.queue(&account).forget();
            }
            cursor = page.cursor;
            if cursor.is_none() {
                return Ok(Some(skipped));
            }
        }
    }
}
