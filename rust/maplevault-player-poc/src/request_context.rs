use std::collections::HashMap;
use url::Url;

/// Per-surface Referer registry mirroring `app/desktop/electron/playerRequestContext.ts`.
/// Isolates `View` and `Window` so async teardown of the embedded view can never wipe
/// the Referer needed by the standalone window (the Cloudflare 403 race fix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlayerRequestOwner {
    View,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerRequestContext {
    pub target_url: String,
    pub referer: String,
}

#[derive(Debug, Default)]
pub struct PlayerRequestRegistry {
    contexts: HashMap<PlayerRequestOwner, PlayerRequestContext>,
}

impl PlayerRequestRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, owner: PlayerRequestOwner, context: Option<PlayerRequestContext>) {
        match context {
            Some(ctx) => {
                self.contexts.insert(owner, ctx);
            }
            None => {
                self.contexts.remove(&owner);
            }
        }
    }

    pub fn find_referer(&self, request_url: &str) -> Option<&str> {
        let requested_origin = Url::parse(request_url).ok()?.origin();
        for ctx in self.contexts.values() {
            if let Ok(target) = Url::parse(&ctx.target_url) {
                if target.origin() == requested_origin {
                    return Some(ctx.referer.as_str());
                }
            }
        }
        None
    }

    pub fn clear(&mut self) {
        self.contexts.clear();
    }
}
