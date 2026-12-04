//! The task classes ported to Rust.

use crate::handler::Registry;

pub mod feed_publisher;
pub mod file_deletion;
pub mod harbormaster;
pub mod identity;
pub mod merge_conflict;
pub mod metamta;
pub mod publish;
pub mod repository;
pub mod review_helper;
pub mod search;
pub mod test_worker;
pub mod update_after_commit;
pub mod webhook;

/// Every ported class.
pub fn registry() -> Registry {
    let mut registry = Registry::default();
    registry.register(feed_publisher::FeedPublisherWorker);
    registry.register(file_deletion::FileDeletionWorker);
    registry.register(harbormaster::BuildWorker);
    registry.register(harbormaster::TargetWorker::default());
    registry.register(harbormaster::LogWorker);
    registry.register(identity::IdentityChangeWorker);
    registry.register(merge_conflict::MergeConflictWorker);
    registry.register(metamta::MetaMTAWorker::default());
    registry.register(publish::PublishWorker);
    registry.register(repository::MessageParserWorker);
    registry.register(repository::ChangeParserWorker);
    registry.register(repository::PublishWorker::from_env());
    registry.register(review_helper::ReviewHelperWorker::default());
    registry.register(search::SearchWorker);
    registry.register(test_worker::TestWorker);
    registry.register(update_after_commit::UpdateObjectAfterCommitWorker::from_env());
    registry.register(webhook::WebhookWorker::default());
    registry
}
