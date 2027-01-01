use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::io::{self, Read, Write};
use std::path::Path;

use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};

use super::{Digest, Error, slug};

const RECIPE_LIMIT: usize = 1024 * 1024;
const INPUT_LIMIT: usize = 8 * 1024 * 1024;
const COMPONENT_LIMIT: usize = 64;
const INPUT_COUNT_LIMIT: usize = 256;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Recipe {
    version: u32,
    runtime: Option<Runtime>,
    platform: Option<Platform>,
    image: Option<String>,
    agent: Option<Agent>,
    components: Vec<Component>,
    tools: Vec<Tool>,
    services: Vec<Service>,
    checks: Vec<Check>,
    setup: Vec<Setup>,
    files: Vec<String>,
    cache_inputs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    path: String,
    digest: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Runtime {
    Native,
    Container,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) enum Platform {
    #[serde(rename = "linux/amd64")]
    LinuxAmd64,
    #[serde(rename = "linux/arm64")]
    LinuxArm64,
    #[serde(rename = "macos/amd64")]
    MacosAmd64,
    #[serde(rename = "macos/arm64")]
    MacosArm64,
    #[serde(rename = "windows/amd64")]
    WindowsAmd64,
    #[serde(rename = "windows/arm64")]
    WindowsArm64,
}

impl std::fmt::Display for Platform {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::LinuxAmd64 => "linux/amd64",
            Self::LinuxArm64 => "linux/arm64",
            Self::MacosAmd64 => "macos/amd64",
            Self::MacosArm64 => "macos/arm64",
            Self::WindowsAmd64 => "windows/amd64",
            Self::WindowsArm64 => "windows/arm64",
        })
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Agent {
    Codex,
    ClaudeCode,
    Antigravity,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct BlockedAgent {
    provider: Agent,
    status: Blocked,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Blocked {
    Blocked,
}

impl BlockedAgent {
    pub(super) fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        let name = match self.provider {
            Agent::Codex => "Codex",
            Agent::ClaudeCode => "Claude Code",
            Agent::Antigravity => "Antigravity",
        };
        writeln!(out, "Agent provider {name}. Agent dispatch is blocked.")
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    name: String,
    version: String,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    name: String,
    image: String,
    readiness: BoundedCommand,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    argv: Vec<String>,
    expect_prefix: String,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundedCommand {
    argv: Vec<String>,
    timeout_seconds: u16,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    argv: Vec<String>,
    timeout_seconds: u16,
    #[serde(default = "root_cwd")]
    cwd: String,
}

fn root_cwd() -> String {
    ".".to_owned()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fingerprint {
    path: String,
    digest: Digest,
    bytes: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resolved {
    version: u32,
    runtime: Runtime,
    pub(super) platform: Platform,
    image: Option<String>,
    pub(super) agent: Option<BlockedAgent>,
    tools: Vec<Tool>,
    services: Vec<Service>,
    checks: Vec<Check>,
    setup: Vec<Setup>,
    files: Vec<Fingerprint>,
    cache_inputs: Vec<Fingerprint>,
}

impl Resolved {
    #[cfg(unix)]
    pub(super) fn validate_live(&self) -> Result<Runtime, Error> {
        if self.version != 1
            || self.platform != Platform::LinuxAmd64
            || self.agent.is_some()
            || !self.services.is_empty()
        {
            return Err(Error::UnsupportedLiveSnapshot);
        }
        // Deserializing a saved revision does not run the TOML validators.
        match (self.runtime, self.image.as_deref()) {
            (Runtime::Native, None) => {}
            (Runtime::Container, Some(image)) => validate_image(image)?,
            _ => return Err(Error::UnsupportedLiveSnapshot),
        }
        for tool in &self.tools {
            if !slug(&tool.name) || !exact_version(&tool.version) {
                return Err(Error::InvalidRecipePin);
            }
        }
        for check in &self.checks {
            validate_check(check)?;
        }
        for step in &self.setup {
            validate_step(step)?;
        }
        for input in self.files.iter().chain(&self.cache_inputs) {
            validate_path(&input.path)?;
            if input.bytes > INPUT_LIMIT {
                return Err(Error::SnapshotStoreCorrupt);
            }
        }
        Ok(self.runtime)
    }

    pub(super) fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        let runtime = match self.runtime {
            Runtime::Native => "native",
            Runtime::Container => "container",
        };
        writeln!(out, "Runtime {runtime} on {}", self.platform)?;
        if let Some(image) = &self.image {
            writeln!(out, "Runtime image {image}")?;
        }
        if let Some(agent) = &self.agent {
            agent.terminal(out)?;
        }
        for tool in &self.tools {
            writeln!(out, "Tool {} {}", tool.name, tool.version)?;
        }
        for service in &self.services {
            writeln!(
                out,
                "Service {} {} (readiness timeout {}s)",
                service.name, service.image, service.readiness.timeout_seconds
            )?;
        }
        for (role, inputs) in [("File", &self.files), ("Cache input", &self.cache_inputs)] {
            for input in inputs {
                writeln!(out, "{role} {} {}", input.path, input.digest)?;
            }
        }
        writeln!(
            out,
            "{} tool checks and {} setup steps declared.",
            self.checks.len(),
            self.setup.len()
        )
    }
}

#[derive(Default)]
struct Definitions {
    runtime: Option<Runtime>,
    platform: Option<Platform>,
    image: Option<String>,
    agent: Option<Agent>,
    tools: BTreeMap<String, Tool>,
    services: BTreeMap<String, Service>,
    checks: BTreeMap<Vec<String>, Check>,
    setup: Vec<Setup>,
    files: BTreeSet<String>,
    cache_inputs: BTreeSet<String>,
}

impl Definitions {
    fn merge(&mut self, recipe: Recipe) -> Result<(), Error> {
        agree(&mut self.runtime, recipe.runtime)?;
        agree(&mut self.platform, recipe.platform)?;
        agree(&mut self.image, recipe.image)?;
        agree(&mut self.agent, recipe.agent)?;

        for tool in recipe.tools {
            if !slug(&tool.name) {
                return Err(Error::InvalidRecipe);
            }
            if !exact_version(&tool.version) {
                return Err(Error::InvalidRecipePin);
            }
            insert(&mut self.tools, tool.name.clone(), tool)?;
        }
        for service in recipe.services {
            if !slug(&service.name) {
                return Err(Error::InvalidRecipe);
            }
            validate_image(&service.image)?;
            validate_command(&service.readiness.argv, service.readiness.timeout_seconds)?;
            insert(&mut self.services, service.name.clone(), service)?;
        }
        for check in recipe.checks {
            validate_check(&check)?;
            insert(&mut self.checks, check.argv.clone(), check)?;
        }
        for step in &recipe.setup {
            validate_step(step)?;
        }
        self.setup.extend(recipe.setup);
        self.files.extend(recipe.files);
        self.cache_inputs.extend(recipe.cache_inputs);
        Ok(())
    }

    fn finish(self, root: &Dir) -> Result<Resolved, Error> {
        let runtime = self.runtime.ok_or(Error::InvalidRecipe)?;
        let platform = self.platform.ok_or(Error::InvalidRecipe)?;
        match (&runtime, &self.image) {
            (Runtime::Container, Some(image)) => validate_image(image)?,
            (Runtime::Native, None) => {}
            _ => return Err(Error::InvalidRecipe),
        }
        if (self.image.is_some() || !self.services.is_empty())
            && !matches!(platform, Platform::LinuxAmd64 | Platform::LinuxArm64)
        {
            return Err(Error::InvalidRecipe);
        }

        let paths = self.files.union(&self.cache_inputs);
        let mut inputs = BTreeMap::new();
        let mut remaining = INPUT_LIMIT;
        for path in paths {
            if inputs.len() == INPUT_COUNT_LIMIT {
                return Err(Error::RecipeTooLarge);
            }
            let content = read(root, path, &mut remaining)?;
            let previous = inputs.insert(
                path.to_ascii_lowercase(),
                Fingerprint {
                    path: path.clone(),
                    digest: Digest::of(&content),
                    bytes: content.len(),
                },
            );
            if previous.is_some() {
                return Err(Error::RecipeConflict);
            }
        }
        let fingerprints = |paths: BTreeSet<String>| {
            paths
                .into_iter()
                .map(|path| inputs[&path.to_ascii_lowercase()].clone())
                .collect()
        };
        Ok(Resolved {
            version: 1,
            runtime,
            platform,
            image: self.image,
            agent: self.agent.map(|provider| BlockedAgent {
                provider,
                status: Blocked::Blocked,
            }),
            tools: self.tools.into_values().collect(),
            services: self.services.into_values().collect(),
            checks: self.checks.into_values().collect(),
            setup: self.setup,
            files: fingerprints(self.files),
            cache_inputs: fingerprints(self.cache_inputs),
        })
    }
}

fn agree<T: PartialEq>(current: &mut Option<T>, value: Option<T>) -> Result<(), Error> {
    if let Some(value) = value {
        if let Some(expected) = current {
            if *expected != value {
                return Err(Error::RecipeConflict);
            }
        } else {
            *current = Some(value);
        }
    }
    Ok(())
}

fn insert<K: Ord, T: PartialEq>(map: &mut BTreeMap<K, T>, key: K, value: T) -> Result<(), Error> {
    match map.entry(key) {
        Entry::Vacant(entry) => {
            entry.insert(value);
            Ok(())
        }
        Entry::Occupied(entry) if *entry.get() == value => Ok(()),
        Entry::Occupied(_) => Err(Error::RecipeConflict),
    }
}

fn exact_version(version: &str) -> bool {
    let core = version.strip_prefix('v').unwrap_or(version);
    let (release, suffix) = core.split_once(['-', '+']).unwrap_or((core, ""));
    let valid_release = release
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()));
    version.len() <= 64
        && valid_release
        && (release.len() == core.len() || !suffix.is_empty())
        && suffix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-'))
}

fn validate_image(image: &str) -> Result<(), Error> {
    let (name, pin) = image.rsplit_once('@').ok_or(Error::InvalidRecipePin)?;
    let valid_name = !name.is_empty()
        && name.len() <= 255
        && name
            .split('/')
            .all(|part| part.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()))
        && name.bytes().all(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || matches!(c, b'-' | b'_' | b'.' | b'/' | b':')
        })
        && !name
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains(':'));
    if valid_name && Digest::parse(pin).is_some() {
        Ok(())
    } else {
        Err(Error::InvalidRecipePin)
    }
}

fn validate_check(check: &Check) -> Result<(), Error> {
    validate_argv(&check.argv)?;
    if check.expect_prefix.is_empty() || !literal(&check.expect_prefix) {
        return Err(Error::InvalidRecipe);
    }
    Ok(())
}

fn validate_step(step: &Setup) -> Result<(), Error> {
    validate_command(&step.argv, step.timeout_seconds)?;
    if step.cwd != "." {
        validate_path(&step.cwd)?;
    }
    Ok(())
}

fn validate_command(argv: &[String], timeout_seconds: u16) -> Result<(), Error> {
    if !(1..=900).contains(&timeout_seconds) {
        return Err(Error::InvalidRecipe);
    }
    validate_argv(argv)
}

fn validate_argv(argv: &[String]) -> Result<(), Error> {
    let executable = argv.first().ok_or(Error::InvalidRecipe)?;
    validate_path(executable.strip_prefix("./").unwrap_or(executable))?;
    if argv.iter().all(|arg| literal(arg)) {
        Ok(())
    } else {
        Err(Error::InvalidRecipe)
    }
}

fn literal(text: &str) -> bool {
    !text.chars().any(char::is_control)
        && !text.as_bytes().windows(2).any(|pair| {
            pair[0] == b'$' && (pair[1].is_ascii_alphanumeric() || b"_{$(".contains(&pair[1]))
        })
        && !text
            .split('%')
            .skip(1)
            .zip(text.split('%').skip(2))
            .any(|(part, _)| {
                !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            })
}

pub(crate) fn validate_path(path: &str) -> Result<(), Error> {
    let valid = !path.is_empty()
        && path.len() <= 240
        && path.split('/').all(|part| {
            let lower = part.to_ascii_lowercase();
            let stem = lower.split('.').next().unwrap_or("");
            let device = matches!(stem, "con" | "prn" | "aux" | "nul")
                || (stem.len() == 4
                    && (stem.starts_with("com") || stem.starts_with("lpt"))
                    && stem.as_bytes()[3].is_ascii_digit());
            let sensitive = lower.starts_with(".env")
                || matches!(
                    lower.as_str(),
                    ".git"
                        | ".ssh"
                        | ".aws"
                        | ".gnupg"
                        | ".config"
                        | ".docker"
                        | ".kube"
                        | ".codex"
                        | ".claude"
                        | ".npmrc"
                        | ".netrc"
                        | ".pypirc"
                        | ".git-credentials"
                        | "credentials"
                        | "credentials.json"
                        | "credentials.toml"
                        | "secrets"
                        | "secrets.toml"
                );
            !part.is_empty()
                && !part.ends_with('.')
                && !device
                && !sensitive
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        });
    if valid {
        Ok(())
    } else {
        Err(Error::UnsafeRecipePath)
    }
}

pub(super) fn resolve(from: &Path) -> Result<Resolved, Error> {
    let filename = from
        .file_name()
        .and_then(|part| part.to_str())
        .ok_or(Error::UnsafeRecipePath)?;
    let parent = from
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let root = Dir::open_ambient_dir(parent, cap_std::ambient_authority())
        .map_err(|_| Error::RecipeInputUnreadable)?;
    let mut graph = Graph {
        root: &root,
        remaining: RECIPE_LIMIT,
        visited: BTreeMap::new(),
        definitions: Definitions::default(),
    };
    graph.visit(filename, None)?;
    graph.definitions.finish(&root)
}

enum Visit {
    Active,
    Resolved(Digest),
}

struct Graph<'a> {
    root: &'a Dir,
    remaining: usize,
    visited: BTreeMap<String, (String, Visit)>,
    definitions: Definitions,
}

impl Graph<'_> {
    fn visit(&mut self, path: &str, pin: Option<&Digest>) -> Result<(), Error> {
        validate_path(path)?;
        let key = path.to_ascii_lowercase();
        if let Some((original, visit)) = self.visited.get(&key) {
            return match visit {
                Visit::Active => Err(Error::ComponentCycle),
                Visit::Resolved(_) if original != path => Err(Error::RecipeConflict),
                Visit::Resolved(actual) => match_pin(pin, actual),
            };
        }
        if self.visited.len() == COMPONENT_LIMIT + 1 {
            return Err(Error::RecipeTooLarge);
        }
        self.visited
            .insert(key.clone(), (path.to_owned(), Visit::Active));
        let content = read(self.root, path, &mut self.remaining)?;
        let text = std::str::from_utf8(&content).map_err(|_| Error::InvalidRecipe)?;
        let text = if text.contains("\r\n") {
            Cow::Owned(text.replace("\r\n", "\n"))
        } else {
            Cow::Borrowed(text)
        };
        let digest = Digest::of(text.as_bytes());
        match_pin(pin, &digest)?;
        let mut recipe: Recipe = toml::from_str(&text).map_err(|_| Error::InvalidRecipe)?;
        if recipe.version != 1 {
            return Err(Error::UnsupportedRecipeVersion);
        }
        for component in std::mem::take(&mut recipe.components) {
            let pin = Digest::parse(&component.digest).ok_or(Error::InvalidRecipePin)?;
            self.visit(&component.path, Some(&pin))?;
        }
        self.definitions.merge(recipe)?;
        self.visited
            .insert(key, (path.to_owned(), Visit::Resolved(digest)));
        Ok(())
    }
}

fn match_pin(pin: Option<&Digest>, actual: &Digest) -> Result<(), Error> {
    if pin.is_some_and(|expected| actual != expected) {
        Err(Error::ComponentPinMismatch)
    } else {
        Ok(())
    }
}

pub(crate) fn read(root: &Dir, path: &str, remaining: &mut usize) -> Result<Vec<u8>, Error> {
    validate_path(path)?;
    let mut dir = root.try_clone().map_err(|_| Error::RecipeInputUnreadable)?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let metadata = dir
            .symlink_metadata(part)
            .map_err(|_| Error::RecipeInputUnreadable)?;
        if parts.peek().is_some() {
            if !metadata.is_dir() || is_link(&metadata) {
                return Err(Error::UnsafeRecipePath);
            }
            dir = dir
                .open_dir_nofollow(part)
                .map_err(|_| Error::UnsafeRecipePath)?;
            if is_link(
                &dir.dir_metadata()
                    .map_err(|_| Error::RecipeInputUnreadable)?,
            ) {
                return Err(Error::UnsafeRecipePath);
            }
        } else {
            if !metadata.is_file() || is_link(&metadata) {
                return Err(Error::UnsafeRecipePath);
            }
            return read_file(&dir, part, remaining);
        }
    }
    Err(Error::UnsafeRecipePath)
}

fn is_link(metadata: &cap_std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_fs_ext::OsMetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn read_file(dir: &Dir, name: &str, remaining: &mut usize) -> Result<Vec<u8>, Error> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir
        .open_with(name, &options)
        .map_err(|_| Error::RecipeInputUnreadable)?;
    let metadata = file.metadata().map_err(|_| Error::RecipeInputUnreadable)?;
    if !metadata.is_file() || is_link(&metadata) || metadata.nlink() != 1 {
        return Err(Error::UnsafeRecipePath);
    }
    let mut bytes = Vec::new();
    file.take(*remaining as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::RecipeInputUnreadable)?;
    *remaining = remaining
        .checked_sub(bytes.len())
        .ok_or(Error::RecipeTooLarge)?;
    Ok(bytes)
}
