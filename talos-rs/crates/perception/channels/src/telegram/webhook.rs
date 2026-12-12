//! Telegram Webhook mode implementation.
//!
//! This module provides webhook-based update receiving for Telegram bots.
//! It integrates with external HTTP servers (like axum) to receive updates.

use std::sync::Arc;

use super::handler::TelegramMessageHandler;
use teloxide::prelude::*;
use tracing::{info, warn};

/// Webhook manager for multiple Telegram accounts.
#[allow(dead_code)]
pub struct WebhookManager {
    handlers: Vec<Arc<TelegramMessageHandler>>,
}

#[allow(dead_code)]
impl WebhookManager {
    pub fn new() -> Self {
        Self {
            handlers: Vec::new(),
        }
    }

    pub fn register_handler(&mut self, handler: TelegramMessageHandler) {
        self.handlers.push(Arc::new(handler));
    }

    pub fn get_handler(&self, account_id: &str) -> Option<Arc<TelegramMessageHandler>> {
        self.handlers
            .iter()
            .find(|h| h.account_id() == account_id)
            .cloned()
    }

    pub fn account_ids(&self) -> Vec<&str> {
        self.handlers.iter().map(|h| h.account_id()).collect()
    }

    pub async fn setup_webhooks(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for handler in &self.handlers {
            if let Some(url) = handler.webhook_url() {
                info!(
                    "Setting up webhook for account {}: {}",
                    handler.account_id(),
                    url
                );

                let bot = &handler.bot;
                bot.set_webhook(url.parse()?).send().await.map_err(|e| {
                    warn!("Failed to set webhook for {}: {}", handler.account_id(), e);
                    e
                })?;

                info!(
                    "Webhook set successfully for account {}",
                    handler.account_id()
                );
            } else {
                warn!(
                    "No webhook URL configured for account {}, skipping webhook setup",
                    handler.account_id()
                );
            }
        }
        Ok(())
    }

    pub async fn teardown_webhooks(&self) {
        for handler in &self.handlers {
            if let Err(e) = handler.bot.delete_webhook().send().await {
                warn!(
                    "Failed to delete webhook for {}: {}",
                    handler.account_id(),
                    e
                );
            } else {
                info!("Webhook deleted for account {}", handler.account_id());
            }
        }
    }
}

impl Default for WebhookManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "webhook_tests.rs"]
mod tests;
