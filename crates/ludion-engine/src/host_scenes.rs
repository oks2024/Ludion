//! The scenes a host keeps outside the content root (`serve --content-root`): the folder of the
//! startup scene, which `scene.load` and `scene.check` read by name and nothing writes.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

pub(crate) struct HostScenes {
    /// The folder's real path.
    dir: PathBuf,
    /// The plain `*.yaml` files it held at boot.
    names: BTreeSet<String>,
}

impl HostScenes {
    pub(crate) fn list(dir: PathBuf) -> io::Result<Self> {
        let dir = dir.canonicalize()?;
        let mut names = BTreeSet::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.ends_with(".yaml") && std::fs::symlink_metadata(entry.path())?.is_file() {
                names.insert(name);
            }
        }
        Ok(Self { dir, names })
    }

    pub(crate) fn holds(&self, path: &str) -> bool {
        self.names.contains(path)
    }

    /// The file behind `path`, or `None` when it is not a listed name. A listed name that is no
    /// longer a plain file of the folder is an error, never another file.
    pub(crate) fn file(&self, path: &str) -> Option<io::Result<PathBuf>> {
        self.holds(path).then(|| self.checked(path))
    }

    fn checked(&self, name: &str) -> io::Result<PathBuf> {
        let file = self.dir.join(name);
        let plain = std::fs::symlink_metadata(&file)?.is_file();
        if plain && file.canonicalize()?.parent() == Some(self.dir.as_path()) {
            return Ok(file);
        }
        Err(io::Error::other(
            "the host's scene is no longer a plain file in the folder it was listed in",
        ))
    }
}
