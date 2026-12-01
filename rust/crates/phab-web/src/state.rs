//! What the pages need from the service.

use phab_core::Config;
use phab_db::Database;

/// The service state the web routes read. `phab-server` implements it for
/// its own state, so pages share the configuration and the connections of
/// the Conduit methods.
pub trait WebState: Send + Sync + 'static {
    /// The database connections.
    fn database(&self) -> &Database;
    /// The Phabricator configuration.
    fn config(&self) -> &Config;
    /// The current Unix time in seconds (`PhabricatorTime::getNow()`).
    fn now(&self) -> i64;
    /// The Remarkup engine, built once from the configuration
    /// ([`crate::remarkup::new_engine()`]).
    fn remarkup(&self) -> &phab_remarkup::Engine;
    /// PHP's Conduit API, which writes go to until the editor is ported.
    fn php(&self) -> Option<&crate::php::PhpConduit>;
    /// `php_uname('n')`, which Herald's transcripts of the edits record.
    fn hostname(&self) -> Option<&str> {
        None
    }
    /// The Searchfox trees of repositories, from `PHAB_SEARCHFOX_TREES`.
    fn searchfox_trees(&self) -> &crate::searchfox::Trees {
        crate::searchfox::Trees::from_env()
    }
    /// The web login settings, present only when Rust logs users in
    /// (`PHAB_RUST_LOGIN=1`); without them the login pages go to PHP.
    fn login(&self) -> Option<&crate::login::LoginSettings> {
        None
    }
    /// The command which detects the MIME types of uploads, from
    /// `PHAB_MIME_COMMAND`; without one, uploads which need a type go to
    /// PHP.
    fn mime_command(&self) -> Option<phab_app_files::mime::MimeCommand> {
        phab_app_files::mime::MimeCommand::from_env()
    }
    /// The client of the requests to other services (Review Helper), which
    /// follows redirects as cURL does for PHP's `HTTPSFuture`.
    fn http_client(&self) -> &reqwest::Client {
        static CLIENT: std::sync::LazyLock<reqwest::Client> =
            std::sync::LazyLock::new(reqwest::Client::new);
        &CLIENT
    }
    /// Whether the URIs of other services are checked as PHP's
    /// `requireValidRemoteURIForFetch()` checks them (https only, a domain
    /// which resolves outside `security.outbound-blacklist`). Tests whose
    /// stand-in services listen on plain HTTP turn it off.
    fn check_service_uris(&self) -> bool {
        true
    }
}
