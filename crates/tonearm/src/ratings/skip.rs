//! While MPD plays in random order, a disliked track it picks is skipped.

use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tonearm_proto::{Command, PlayState, Player, Queue, Rating, ServerMsg, Track};

use super::{Ratings, Taste};
use crate::engine::Handle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Chosen {
    Id(u32),
    Uri(String),
}

/// The queue entry to skip now, if any. Never when the whole queue is disliked: that would
/// skip for ever.
fn unwanted<'a>(
    p: &'a Player,
    q: &Queue,
    taste: &Taste,
    chosen: Option<&Chosen>,
) -> Option<&'a Track> {
    let t = p.current.as_ref()?;
    let picked = match chosen {
        Some(Chosen::Id(id)) => *id == t.id,
        Some(Chosen::Uri(uri)) => *uri == t.uri,
        None => false,
    };
    let disliked = |uri: &str| taste.rating(uri) == Some(Rating::Dislike);
    (p.options.random
        && p.state == PlayState::Play
        && !picked
        && disliked(&t.uri)
        && q.tracks.iter().any(|t| !disliked(&t.uri)))
    .then_some(t)
}

pub fn spawn(ratings: Arc<Ratings>, player: Handle) {
    tokio::spawn(async move {
        let mut rated = ratings.subscribe();
        // The entry a skip was already sent for.
        let mut sent = None;
        loop {
            let Some((snap, mut rx)) = player.subscribe().await else {
                return;
            };
            let (mut p, mut q) = (snap.player, snap.queue);
            loop {
                match unwanted(&p, &q, &ratings.taste(), ratings.chosen().as_ref()) {
                    Some(t) if sent != Some(t.id) => {
                        sent = Some(t.id);
                        if let Err(e) = player.command(&Command::Next).await {
                            tracing::debug!(error = %e, "cannot skip a disliked track");
                        }
                    }
                    Some(_) => {}
                    None => sent = None,
                }
                tokio::select! {
                    r = rated.changed() => if r.is_err() { return },
                    msg = rx.recv() => match msg {
                        Ok(ServerMsg::Patch(patch)) => {
                            if let Some(np) = patch.player {
                                p = np;
                            }
                            if let Some(qp) = &patch.queue
                                && !q.apply(qp)
                            {
                                break;
                            }
                        }
                        Ok(ServerMsg::Snapshot(s)) => (p, q) = (s.player, s.queue),
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return,
                    },
                }
            }
        }
    });
}
