//! Reading a voxel model or an assembly together with the palette file its `palette.from` names.
//! This is where the engine does that IO; [`ludion_scene`] merges the two without any.

use ludion_assets::AssetRoot;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_scene::{AssemblyDocument, PaletteReader, VoxelDocument};

use crate::asset_cache::{SourceFiles, fold_source_hashes};

/// A document with its palette merged in, and what it was read from.
pub(crate) struct Sourced<T> {
    /// The loaded document; its `palette_include` is `None`.
    pub doc: T,
    /// The document's content hash, folded with the palette file's when it names one.
    pub hash: u64,
    /// `(path, that file's own content hash)`: the document first, then the palette file.
    pub sources: SourceFiles,
}

/// The voxel model at `root`/`rel`.
///
/// # Errors
/// `L1101` if the file cannot be read, `L1113`/`L1114` for the document, `L1147` for its palette
/// include, and `L1321` if either path leaves the project.
pub(crate) fn voxel(
    root: AssetRoot<'_>,
    rel: &str,
) -> Result<Sourced<VoxelDocument>, Vec<Diagnostic>> {
    let not_text = || {
        Diagnostic::new(
            code::VOXEL_DOCUMENT_STRUCTURE,
            format!("voxel asset `{rel}` is not valid UTF-8 text"),
        )
        .with_help("a voxel document is a strict-YAML text file (`voxels/*.voxel.yaml`)")
    };
    sourced(root, rel, not_text, ludion_scene::load_voxel)
}

/// The assembly document at `root`/`rel`, without its parts and clips.
///
/// # Errors
/// [`voxel`]'s, with `L1137`/`L1138` for the document.
pub(crate) fn assembly(
    root: AssetRoot<'_>,
    rel: &str,
) -> Result<Sourced<AssemblyDocument>, Vec<Diagnostic>> {
    let not_text = || {
        Diagnostic::new(
            code::ASSEMBLY_DOCUMENT_STRUCTURE,
            format!("assembly asset `{rel}` is not valid UTF-8 text"),
        )
        .with_help("an assembly document is a strict-YAML text file (`*.assembly.yaml`)")
    };
    sourced(root, rel, not_text, ludion_scene::load_assembly)
}

fn sourced<T>(
    root: AssetRoot<'_>,
    rel: &str,
    not_text: impl FnOnce() -> Diagnostic,
    load: impl FnOnce(&str, &mut PaletteReader<'_>) -> Result<T, Vec<Diagnostic>>,
) -> Result<Sourced<T>, Vec<Diagnostic>> {
    let bytes = ludion_assets::load_bytes(root, rel).map_err(|diagnostic| vec![diagnostic])?;
    let source = std::str::from_utf8(&bytes.bytes).map_err(|_| vec![not_text()])?;
    let mut sources = vec![(rel.to_string(), bytes.hash)];
    let doc = load(source, &mut |from| {
        let (text, path, hash) = read_palette(root, rel, from)?;
        sources.push((path, hash));
        Ok(text)
    })?;
    let included: Vec<u64> = sources[1..].iter().map(|(_, hash)| *hash).collect();
    Ok(Sourced {
        doc,
        hash: fold_source_hashes(bytes.hash, &included),
        sources,
    })
}

/// The palette file `from` names, beside the document `rel`: its text, its path and its content hash.
pub(crate) fn read_palette(
    root: AssetRoot<'_>,
    rel: &str,
    from: &str,
) -> Result<(String, String, u64), Vec<Diagnostic>> {
    let path = ludion_core::paths::sibling(rel, from);
    let bytes = ludion_assets::load_bytes(root, &path).map_err(|inner| vec![unread(inner)])?;
    let text = std::str::from_utf8(&bytes.bytes).map_err(|_| {
        vec![
            Diagnostic::new(
                code::SPRITE_PALETTE_STRUCTURE,
                format!("the shared palette `{from}` is not valid UTF-8 text"),
            )
            .with_path("/palette/from")
            .with_help("a palette document is a strict-YAML text file (`*.palette.yaml`)"),
        ]
    })?;
    Ok((text.to_string(), path, bytes.hash))
}

/// A read failure of the palette file, pointed at the include that named it. A path outside the
/// project keeps its own `L1321`.
fn unread(mut inner: Diagnostic) -> Diagnostic {
    if inner.code != code::CONTENT_PATH_OUTSIDE_ROOT {
        inner.code = code::SPRITE_PALETTE_STRUCTURE;
        inner.message = format!(
            "could not read the palette that `palette.from` names: {}",
            inner.message
        );
    }
    inner.path = Some("/palette/from".to_string());
    inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_testkit::ScratchDir;

    const PALETTE: &str = "format: 1\nkind: palette\npalette:\n  A:\n    color: \"#cc4422\"\n";

    fn model(from: &str) -> String {
        format!(
            "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: {from}\nslices:\n  -\n    - \"A\"\n"
        )
    }

    fn assembly_model(from: &str) -> String {
        format!(
            "format: 1\nkind: assembly\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: {from}\nparts:\n  - name: body\n    file: m.part.yaml\n    place:\n      - 0\n      - 0\n      - 0\n"
        )
    }

    /// The first diagnostic both readers give for `from`, beside a model in `models/`.
    fn refused(dir: &ScratchDir, from: &str) -> Diagnostic {
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/m.voxel.yaml"), model(from)).unwrap();
        std::fs::write(dir.join("models/m.assembly.yaml"), assembly_model(from)).unwrap();
        let root = AssetRoot::content(dir.path());
        let voxel = voxel(root, "models/m.voxel.yaml").err().expect("refused");
        let assembly = assembly(root, "models/m.assembly.yaml")
            .err()
            .expect("refused");
        assert_eq!(voxel, assembly);
        assert!(
            voxel
                .iter()
                .all(|d| d.path.as_deref() == Some("/palette/from")),
            "{voxel:?}"
        );
        voxel[0].clone()
    }

    #[test]
    fn an_unusable_palette_is_reported_at_the_include() {
        let dir = ScratchDir::new("palette-source-defects");

        let missing = refused(&dir, "gone.palette.yaml");
        assert_eq!(missing.code.as_str(), "L1147");
        assert!(
            missing
                .message
                .contains("could not read asset `models/gone.palette.yaml`"),
            "{}",
            missing.message
        );

        std::fs::write(dir.join("models/kind.palette.yaml"), model("x")).unwrap();
        let wrong = refused(&dir, "kind.palette.yaml");
        assert_eq!(wrong.code.as_str(), "L1147");
        assert!(
            wrong.message.contains("kind.palette.yaml"),
            "{}",
            wrong.message
        );

        std::fs::write(
            dir.join("models/broken.palette.yaml"),
            PALETTE.replace("#cc4422", "red"),
        )
        .unwrap();
        let broken = refused(&dir, "broken.palette.yaml");
        assert_eq!(broken.code.as_str(), "L1147");
        assert!(
            broken.message.contains("broken.palette.yaml"),
            "{}",
            broken.message
        );

        std::fs::write(dir.join("models/binary.palette.yaml"), [0xff, 0xfe]).unwrap();
        let binary = refused(&dir, "binary.palette.yaml");
        assert!(
            binary.message.contains("not valid UTF-8"),
            "{}",
            binary.message
        );

        let outside = refused(&dir, "../../up.palette.yaml");
        assert_eq!(outside.code, code::CONTENT_PATH_OUTSIDE_ROOT);
    }
}
