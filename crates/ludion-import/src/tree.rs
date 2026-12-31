use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ownership;

use crate::Import;

/// What a successful glTF import wrote, for the line `run_gltf` and `ludion sync` print.
pub struct GltfImported {
    /// Entities in the written prefab.
    pub parts: usize,
    /// Mesh documents written.
    pub meshes: usize,
    /// Texture PNGs written.
    pub textures: usize,
    /// Animation clips written.
    pub clips: usize,
    /// [`Import::warnings`]; never fatal.
    pub warnings: Vec<Diagnostic>,
}

/// Compiles `input` and writes its tree under `out`: the whole plan is validated before any file
/// is written.
///
/// A panic anywhere in here is an `L1201`, as for [`import_guarded`](crate::import_guarded). One
/// while writing can leave part of the tree under `out`, never a prefab naming a missing file.
///
/// ```no_run
/// use std::path::Path;
///
/// let imported = ludion_import::import_gltf(
///     Path::new("art/crate.glb"),
///     Path::new("assets/crate"),
///     &ludion_import::ImportOptions::default(),
/// );
/// assert!(imported.is_ok());
/// ```
pub fn import_gltf(
    input: &Path,
    out: &Path,
    options: &crate::ImportOptions,
) -> Result<GltfImported, Vec<Diagnostic>> {
    crate::guarded(|| import_tree(input, out, options))
}

fn import_tree(
    input: &Path,
    out: &Path,
    options: &crate::ImportOptions,
) -> Result<GltfImported, Vec<Diagnostic>> {
    let out = &ownership::without_missing_dots(out);
    let clips_dir = out.join(crate::CLIP_DIR);
    let bytes = ludion_assets::check_typed(input).and_then(|()| std::fs::read(input));
    let bytes = bytes.map_err(|error| {
        vec![
            Diagnostic::new(
                code::IMPORT_INVALID_GLTF,
                format!("could not read `{}`: {error}", input.display()),
            )
            .with_help(ludion_assets::link_help(
                &error,
                "check the path (relative to the current directory) and permissions",
            )),
        ]
    })?;
    let base_dir = input.parent().unwrap_or(Path::new("."));

    let mut import = crate::import(&bytes, crate::ExternalFiles::Beside(base_dir), options)?;

    // The importer sees bytes, not paths: the provenance marker is the input relative to the prefab.
    import.prefab.generated_from = Some(
        crate::relative_to(out, input, code::IMPORT_OUTPUT_IO)
            .map_err(|diagnostic| vec![diagnostic])?,
    );
    // Emit the prefab canonically (registry supplies component/field order), then re-validate the
    // whole plan as `check-scene` does before writing anything — an imported tree that would not
    // check is a bug, caught here rather than written out.
    let registry = ludion_components::builtin_registry();
    let prefab_yaml = ludion_scene::emit_prefab(&import.prefab, &registry);
    let checked = ludion_scene::check_prefab(&prefab_yaml, &registry)?;
    let body = checked.to_scene();
    for errors in [
        ludion_components::validators::scene_hierarchy_body_diagnostics(&body),
        ludion_components::validators::prefab_singleton_diagnostics(&body),
    ] {
        if !errors.is_empty() {
            return Err(errors);
        }
    }
    validate_meshes(&import)?;
    // The importer sees bytes, not paths: the provenance marker is the input relative to `clips/`.
    let source = crate::relative_to(&clips_dir, input, code::IMPORT_OUTPUT_IO)
        .map_err(|diagnostic| vec![diagnostic])?;
    for clip in &mut import.clips {
        clip.doc.generated_from = Some(source.clone());
    }
    validate_clips(&import)?;

    check_tree(&import, out).map_err(|diagnostic| vec![diagnostic])?;
    let stale = import.stale_outputs(out);
    if !stale.is_empty() {
        return Err(vec![
            Diagnostic::new(
                code::CREATE_TARGET_EXISTS,
                format!(
                    "`{}` holds files this import would not write: {}",
                    out.display(),
                    stale.join(", ")
                ),
            )
            .with_help(format!(
                "a re-import must not leave stale files beside the new tree: pass another `--out`, \
                 or delete `{}` and import again (anything made by hand in it goes too; an \
                 `[[import]]` table under `ludion sync` keeps a tree current for you)",
                out.display()
            )),
        ]);
    }

    refuse_foreign_tree(&import, out, &prefab_yaml).map_err(|diagnostic| vec![diagnostic])?;

    #[cfg(test)]
    tests::panic_if_armed();

    import
        .write(out, &prefab_yaml)
        .map_err(|diagnostic| vec![diagnostic])?;

    Ok(GltfImported {
        parts: import.prefab.entities.len(),
        meshes: import.meshes.len(),
        textures: import.textures.len(),
        clips: import.clips.len(),
        warnings: std::mem::take(&mut import.warnings),
    })
}

/// Refuses (`L1203`) a tree that a link takes out of the project `out` is spelled in, before any of
/// it is listed or written.
fn check_tree(import: &crate::Import, out: &Path) -> Result<(), Diagnostic> {
    let folders = [crate::MESH_DIR, crate::CLIP_DIR, crate::TEXTURE_DIR];
    // A name in each folder, since each is listed whether or not the plan writes there.
    let listed = folders.map(|folder| format!("{folder}/_"));
    let planned = std::iter::once(crate::PREFAB_FILE)
        .chain(listed.iter().map(String::as_str))
        .chain(import.meshes.iter().map(|mesh| mesh.rel_path.as_str()))
        .chain(import.clips.iter().map(|clip| clip.rel_path.as_str()))
        .chain(
            import
                .textures
                .iter()
                .map(|texture| texture.rel_path.as_str()),
        );
    for name in planned {
        let path = out.join(name);
        ludion_assets::check_output(&path).map_err(|error| {
            crate::diagnostics::output_io(format!("`{}` is not written: {error}", out.display()))
                .with_help(
                    "replace the link by the real folder, or pass an `--out` outside the project",
                )
        })?;
    }
    Ok(())
}

/// Refuses (`L0030`) to write over a tree this input did not make. A prefab at `out` names its
/// source; without one, as in a first import killed before writing it, every planned file must be
/// absent or already hold its bytes.
fn refuse_foreign_tree(import: &Import, out: &Path, prefab_yaml: &str) -> Result<(), Diagnostic> {
    let refused = |why: String| {
        Diagnostic::new(code::CREATE_TARGET_EXISTS, why).with_help(format!(
            "pass another `--out`, or move the file away; delete `{}` only if nothing in it was \
             made by hand",
            out.display()
        ))
    };
    let prefab = out.join(crate::PREFAB_FILE);
    let unreadable = |path: &Path, error: std::io::Error| {
        refused(format!("could not read `{}`: {error}", path.display()))
    };
    let ours = ownership::generated_from(prefab_yaml);
    match std::fs::read_to_string(&prefab) {
        Ok(existing) => {
            let theirs = ownership::generated_from(&existing);
            if theirs
                .zip(ours)
                .is_some_and(|(theirs, ours)| theirs.eq_ignore_ascii_case(ours))
            {
                return Ok(());
            }
            let owner = theirs.map_or("no source".to_string(), |source| format!("`{source}`"));
            return Err(refused(format!(
                "`{}` was not imported from this input (its `generated_from:` names {owner})",
                prefab.display()
            )));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            match std::fs::symlink_metadata(&prefab) {
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Ok(_) => return Err(unreadable(&prefab, error)),
                Err(stat) => return Err(unreadable(&prefab, stat)),
            }
        }
        Err(error) => return Err(unreadable(&prefab, error)),
    }
    let mut planned: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for mesh in &import.meshes {
        let bytes = ludion_scene::emit_mesh(&mesh.doc).into_bytes();
        planned.push((out.join(&mesh.rel_path), bytes));
    }
    for clip in &import.clips {
        let bytes = ludion_scene::emit_animation(&clip.doc).into_bytes();
        planned.push((out.join(&clip.rel_path), bytes));
    }
    for texture in &import.textures {
        planned.push((out.join(&texture.rel_path), texture.png.clone()));
    }
    let outputs = planned
        .iter()
        .map(|(path, bytes)| (path.as_path(), bytes.as_slice()));
    match ownership::foreign_output(outputs) {
        Ok(None) => Ok(()),
        Ok(Some(path)) => Err(refused(format!(
            "`{}` exists and is not what this import writes",
            path.display()
        ))),
        Err(error) => Err(refused(format!(
            "could not read what stands under `{}`: {error}",
            out.display()
        ))),
    }
}

/// Re-validates every emitted clip document, `generated_from` included.
fn validate_clips(import: &Import) -> Result<(), Vec<Diagnostic>> {
    for clip in &import.clips {
        let text = ludion_scene::emit_animation(&clip.doc);
        ludion_scene::check_animation(&text)?;
    }
    Ok(())
}

/// Re-validates every emitted mesh document (defensive — the importer builds them valid).
fn validate_meshes(import: &Import) -> Result<(), Vec<Diagnostic>> {
    for mesh in &import.meshes {
        let text = ludion_scene::emit_mesh(&mesh.doc);
        ludion_scene::check_mesh(&text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
    }

    /// Stands for a panic no known input causes, between the plan's checks and its write.
    pub(super) fn panic_if_armed() {
        assert!(!ARMED.get(), "armed before the write");
    }

    #[test]
    fn a_panic_after_the_plan_is_l1201_and_writes_nothing() {
        let scratch =
            std::env::temp_dir().join(format!("ludion-import-guard-{}", std::process::id()));
        std::fs::create_dir_all(&scratch).expect("scratch");
        let input = scratch.join("one.gltf");
        std::fs::write(
            &input,
            r#"{"asset":{"version":"2.0"},"nodes":[{"name":"one"}]}"#,
        )
        .expect("input");
        let out = scratch.join("out");

        ARMED.set(true);
        let result = crate::import_gltf(&input, &out, &crate::ImportOptions::default());
        ARMED.set(false);

        let errors = result.err().expect("the panic is an error");
        assert_eq!(errors[0].code.as_str(), "L1201");
        assert!(
            errors[0].message.contains("armed before the write"),
            "{errors:?}"
        );
        assert!(!out.exists());
        std::fs::remove_dir_all(&scratch).expect("scratch removed");
    }
}
