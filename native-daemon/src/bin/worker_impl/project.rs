use agent_social_local_ipc::{private_project_name, valid_project_root};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(target_os = "macos")]
#[path = "project/darwin.rs"]
mod darwin;
#[cfg(target_os = "macos")]
pub(crate) use darwin::{list, read};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub(crate) root: PathBuf,
    pub(crate) identity: (u64, u64),
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

#[cfg(unix)]
fn identity(directory: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = directory.symlink_metadata()?;
    if !metadata.is_dir() {
        return Err(denied());
    }
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(unix)]
fn contains(root: &Path, directory: &Path) -> io::Result<bool> {
    let expected = identity(root)?;
    for ancestor in directory.ancestors() {
        if identity(ancestor)? == expected {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(windows)]
fn identity(directory: &Path) -> io::Result<(u64, u64)> {
    Ok(agent_social_local_ipc::windows::hold_ntfs_dir(directory)?.identity())
}

#[cfg(windows)]
fn contains(root: &Path, directory: &Path) -> io::Result<bool> {
    use agent_social_local_ipc::windows::hold_ntfs_dir;
    hold_ntfs_dir(root)?.contains(&hold_ntfs_dir(directory)?)
}

impl Binding {
    pub(crate) fn valid(&self) -> bool {
        valid_project_root(&self.root) && self.identity != (0, 0)
    }

    pub(crate) fn capture(directory: &Path, runtime: &Path) -> io::Result<Self> {
        if !valid_project_root(directory) {
            return Err(denied());
        }
        let expected = identity(directory)?;
        let root = fs::canonicalize(directory)?;
        #[cfg(unix)]
        if directory != root {
            return Err(denied());
        }
        if let Some(home) = std::env::home_dir()
            && contains(&root, &home.canonicalize()?)?
        {
            return Err(denied());
        }
        for protected in [
            Some(runtime.to_owned()),
            agent_social_local_ipc::config_home(),
            std::env::var_os("AGENT_SOCIAL_CONFIG_DIR").map(PathBuf::from),
        ]
        .into_iter()
        .flatten()
        {
            let protected = match protected.canonicalize() {
                Err(error) if error.kind() == io::ErrorKind::NotFound && protected != runtime => {
                    continue;
                }
                other => other?,
            };
            if contains(&root, &protected)? || contains(&protected, &root)? {
                return Err(denied());
            }
        }
        let binding = Self {
            root,
            identity: expected,
        };
        if !binding.valid() || identity(&binding.root)? != expected {
            return Err(denied());
        }
        Ok(binding)
    }

    pub(crate) fn verify(&self, runtime: &Path) -> io::Result<()> {
        if &Self::capture(&self.root, runtime)? != self {
            return Err(denied());
        }
        Ok(())
    }
}

pub(crate) fn permitted(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
        && !name.ends_with(['.', ' '])
        && (!lower.starts_with('.')
            || matches!(
                lower.as_str(),
                ".github"
                    | ".gitlab"
                    | ".gitignore"
                    | ".gitattributes"
                    | ".editorconfig"
                    | ".dockerignore"
            ))
        && !private_project_name(name)
}

#[cfg(test)]
#[path = "project/tests.rs"]
mod tests;
