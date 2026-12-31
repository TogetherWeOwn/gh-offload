use std::num::NonZeroU64;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::setup::Project;
use super::transport::{Http, JSON};
use super::{ReadIssue, decode};
use crate::request::{GitHubId, Visibility};

const GRANT_VAR: &str = "GH_OFFLOAD_TRUSTED_APP_GRANT";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    installation_id: NonZeroU64,
    app_id: NonZeroU64,
    app_owner_id: NonZeroU64,
    repository_owner_id: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Grant {
    version: u8,
    identity: Identity,
    repository_id: NonZeroU64,
    app_slug: String,
    expires_at: String,
    token_sha256: String,
    permissions: Permissions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    actions: String,
    administration: String,
    contents: String,
    metadata: String,
}

#[derive(Deserialize)]
struct Id {
    id: NonZeroU64,
}

impl Grant {
    pub(crate) fn read(http: &Http) -> Result<Self, ReadIssue> {
        let text = std::env::var(GRANT_VAR).map_err(|_| ReadIssue::InstallationGrantUnverified)?;
        Self::parse(&text, http, OffsetDateTime::now_utc())
    }

    fn parse(text: &str, http: &Http, now: OffsetDateTime) -> Result<Self, ReadIssue> {
        let invalid = ReadIssue::InstallationGrantUnverified;
        if text.len() > 4096 {
            return Err(invalid);
        }
        let grant: Self = serde_json::from_str(text).map_err(|_| invalid)?;
        if grant.version != 1
            || grant.app_slug.is_empty()
            || grant.app_slug.len() > 100
            || !grant
                .app_slug
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || !http.matches_installation_token(&grant.token_sha256)
            || grant.permissions.actions != "write"
            || grant.permissions.administration != "read"
            || grant.permissions.contents != "read"
            || grant.permissions.metadata != "read"
        {
            return Err(invalid);
        }
        grant.require_current(now)?;
        Ok(grant)
    }

    pub(crate) fn require_current(&self, now: OffsetDateTime) -> Result<(), ReadIssue> {
        let invalid = ReadIssue::InstallationGrantUnverified;
        let expiry = OffsetDateTime::parse(&self.expires_at, &Rfc3339).map_err(|_| invalid)?;
        if expiry <= now || expiry > now + time::Duration::hours(1) {
            return Err(invalid);
        }
        Ok(())
    }

    pub(crate) fn identity(&self) -> Identity {
        self.identity
    }

    pub(crate) fn verify(
        &self,
        http: &Http,
        project: &Project,
        budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
    ) -> Result<GitHubId, ReadIssue> {
        let repository = &project.metadata;
        if repository.visibility != Visibility::Public || repository.fork || repository.archived {
            return Err(ReadIssue::RepositoryIneligible);
        }
        if repository.id.nonzero() != self.repository_id {
            return Err(ReadIssue::IdentityMismatch);
        }

        #[derive(Deserialize)]
        struct Listing {
            total_count: u64,
            repositories: Vec<InstalledRepository>,
        }
        #[derive(Deserialize)]
        struct InstalledRepository {
            id: NonZeroU64,
            full_name: String,
            owner: Id,
            private: bool,
            fork: bool,
        }
        let get = |path: &str| http.get_path_with_budget(path, JSON, budget()?);
        let listed: Listing = decode(&get("/installation/repositories?per_page=2")?)?;
        if listed.total_count != 1
            || !matches!(listed.repositories.as_slice(), [repo]
                if repo.id == self.repository_id
                    && repo.full_name == repository.name
                    && repo.owner.id == self.identity.repository_owner_id
                    && !repo.private && !repo.fork)
        {
            return Err(ReadIssue::InstallationRepositoryUnverified);
        }

        #[derive(Deserialize)]
        struct App {
            id: NonZeroU64,
            slug: String,
            owner: Id,
        }
        #[derive(Deserialize)]
        struct User {
            id: u64,
            login: String,
            #[serde(rename = "type")]
            kind: String,
        }
        let app: App = decode(&get(&format!("/apps/{}", self.app_slug))?)?;
        if app.id != self.identity.app_id
            || app.owner.id != self.identity.app_owner_id
            || app.slug != self.app_slug
        {
            return Err(ReadIssue::IdentityMismatch);
        }
        let bot: User = decode(&get(&format!("/users/{}%5Bbot%5D", app.slug))?)?;
        if bot.kind != "Bot" || bot.login != format!("{}[bot]", app.slug) {
            return Err(ReadIssue::IdentityMismatch);
        }
        GitHubId::new(bot.id).ok_or(ReadIssue::InvalidResponse)
    }
}
