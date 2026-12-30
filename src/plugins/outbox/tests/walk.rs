//! One text, translated, blocked by the guard, rewritten and sent, with Parlo
//! killed after every commit and every effect.

use super::*;

pub(crate) const TYPED: &str = "Isso está errado DE NOVO. Alguém leu isso?";
pub(crate) const REWRITE: &str = "Could you check this once more, please?";

struct Walk<'a> {
    world: World,
    plugins: &'a mut dyn Plugins,
    /// The message box, whose draft survives a kill.
    boxed: Option<String>,
    /// What the contact got.
    arrived: Vec<String>,
}

fn hooks() -> Vec<Hook> {
    vec![
        hook(TRANSLATION, Stage::Transform, OnError::Park),
        hook(GUARD, Stage::Guard, OnError::Park),
    ]
}

impl Walk<'_> {
    /// Does the next thing somebody would do, or answers that it is over.
    fn step(&mut self) -> bool {
        let world = &mut self.world;
        if let Some(release) = world.out.releases.pop() {
            world.store(&release, 0);
            if fuse::effect() {
                self.arrived.push(release.text.clone());
            }
            world.end(&release.ticket, 0, End::Done);
            return true;
        }
        if let Some(back) = world.out.offered.pop() {
            if fuse::effect() {
                self.boxed = Some(back.text);
            }
            world
                .outbox
                .returned(&world.db, &mut world.out, &back.ticket, Ok(()), world.now);
            return true;
        }
        if let Some(call) = world.out.calls.first().cloned() {
            let answer = match call.hook.stage {
                Stage::Intercept => unreachable!("no hook here is one"),
                Stage::Transform if call.text == REWRITE => {
                    self.plugins.transform(&call, Translates::Same)
                }
                Stage::Transform => self.plugins.transform(&call, Translates::Preview),
                Stage::Guard if call.text == REWRITE => {
                    self.plugins.guard(&call, Judges::Clean, false)
                }
                Stage::Guard => self.plugins.guard(&call, Judges::Rejects, false),
            };
            world.answer(call.call, answer);
            return true;
        }
        let Some(ticket) = world.outbox.tickets().first().cloned() else {
            let Some(text) = self.boxed.take() else {
                return false;
            };
            let accepted = world.accept(super::text(ANA, &text));
            assert!(accepted.is_ok() || fuse::burnt());
            return true;
        };
        assert_eq!(ticket.state, State::Parked);
        let has = |id: &str| ticket.findings.iter().any(|finding| finding.id == id);
        let id = ticket.id.as_str();
        // The user looks before sending again, and takes away what is in the
        // box already.
        if has("maybe-sent") && self.arrived.contains(&ticket.text) || self.boxed.is_some() {
            world
                .outbox
                .delete(&world.db, &mut world.out, id, world.now)
                .unwrap();
        } else if ticket.holder.is_some() {
            let (text, mentions) = self.plugins.press(&ticket, ticket.typed != REWRITE);
            let shown = text.iter().cloned().collect();
            world
                .outbox
                .acted(TRANSLATION, id, "press", shown, world.now);
            let gone_on = world.outbox.resolve(
                &world.db,
                &mut world.out,
                TRANSLATION,
                id,
                text,
                mentions,
                "press",
                world.now,
            );
            assert!(gone_on.is_ok() || fuse::burnt(), "{gone_on:?}");
        } else if has("rejected") {
            assert!(!ticket.can_send());
            world.outbox.acted(GUARD, id, "use", Vec::new(), world.now);
            let rewrite = Some((REWRITE.to_owned(), Vec::new()));
            world
                .outbox
                .restore(
                    &world.db,
                    &mut world.out,
                    GUARD,
                    id,
                    rewrite,
                    "use",
                    1,
                    world.now,
                )
                .unwrap();
        } else {
            let accepted: Vec<_> = ticket
                .findings
                .iter()
                .map(|finding| (finding.by.clone(), finding.id.clone()))
                .collect();
            let sent = world
                .outbox
                .send(&world.db, &mut world.out, id, &accepted, world.now);
            assert!(sent.is_ok() || fuse::burnt(), "{sent:?}");
        }
        true
    }
}

/// Answers how many steps there were before Parlo was killed for the last
/// time, which grows until it never is.
fn walk(plugins: &mut dyn Plugins, kill_after: u32) -> bool {
    let mut walk = Walk {
        world: World::new(hooks()),
        plugins,
        boxed: None,
        arrived: Vec::new(),
    };
    fuse::light(kill_after);
    walk.world.accept(super::text(ANA, TYPED)).unwrap();
    let mut killed = false;
    for _ in 0..100 {
        if fuse::burnt() {
            killed = true;
            walk.world.restart();
            let held = walk.world.outbox.tickets();
            let messages: i64 = walk
                .world
                .db
                .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
                .unwrap();
            assert!(
                !held.is_empty() || walk.boxed.is_some() || messages == 1,
                "after step {kill_after} the text is in a ticket, the box or a message"
            );
            // A message that is stored is upstream's to send.
            if messages == 1 && walk.arrived.is_empty() {
                assert!(held.is_empty() && walk.boxed.is_none());
                return killed;
            }
        }
        if !walk.step() {
            assert_eq!(walk.arrived, [REWRITE], "killed after step {kill_after}");
            let left: i64 = walk
                .world
                .db
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM plugin_tickets)
                        + (SELECT COUNT(*) FROM plugin_ticket_parts)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(left, 0, "nothing of a message sent stays held");
            return killed;
        }
    }
    panic!("killed after step {kill_after}, the text never got through");
}

pub(crate) fn every_kill(plugins: &mut dyn Plugins) {
    let mut steps = 1;
    while walk(plugins, steps) {
        steps += 1;
    }
    assert!(steps > 20, "only {steps} steps to die after");
}

#[test]
fn a_text_survives_a_kill_after_every_step_and_leaves_once() {
    every_kill(&mut Written::default());
}
