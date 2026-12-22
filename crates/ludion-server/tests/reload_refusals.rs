//! A save the engine refuses while a host watches the content root: a `log` event names it, the
//! pathless `asset.reload` lists it, and it clears when the file loads.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_engine::{DocStore, Engine};
use ludion_protocol::command::AssetReloadParams;
use ludion_protocol::event::Event;
use ludion_protocol::frame::FrameFormat;
use ludion_protocol::{Channel, Command, RefusedReload, ResponseBody, SubscribeMode};
use ludion_server::{AssetWatch, Server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Only a stall bound.
const READ: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Weapon {
    damage: f32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone)]
struct Quest {
    weapon: String,
}

const BOW: &str = "format: 1\nkind: weapon\ndamage: 1.0\n";

struct Host {
    root: PathBuf,
    client: ludion_client::Client,
    server: Server,
    watch: AssetWatch,
}

impl Host {
    /// Serves a weapon-and-quest doc game over a fresh content root, watched.
    fn start(label: &str) -> Host {
        let root =
            std::env::temp_dir().join(format!("ludion-refusals-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("bow.yaml"), BOW).unwrap();
        std::fs::write(
            root.join("hunt.yaml"),
            "format: 1\nkind: quest\nweapon: bow.yaml\n",
        )
        .unwrap();
        let engine = Engine::builder()
            .doc_kind::<Weapon>("weapon")
            .doc_kind::<Quest>("quest")
            .validate_docs(|world| {
                let (Some(quests), Some(weapons)) = (
                    world.resource::<DocStore<Quest>>(),
                    world.resource::<DocStore<Weapon>>(),
                ) else {
                    return Vec::new();
                };
                quests
                    .iter()
                    .filter(|(_, quest)| weapons.get(&quest.weapon).is_none())
                    .map(|(name, quest)| {
                        Diagnostic::new(
                            code::DOC_REFERENCE_UNRESOLVED,
                            format!("`{name}` names the missing weapon `{}`", quest.weapon),
                        )
                        .with_path(format!("quest/{name}/weapon"))
                    })
                    .collect()
            })
            .project_root(&root)
            .build()
            .unwrap();
        let server = Server::bind(engine, "127.0.0.1:0").expect("server binds");
        let mut client = ludion_client::Client::connect(&server.url()).unwrap();
        for channel in [Channel::Log, Channel::AssetReloaded] {
            client
                .subscribe(channel, SubscribeMode::default(), FrameFormat::Qoi)
                .unwrap();
        }
        let watch = server
            .watch_assets(&root, Duration::from_millis(50))
            .expect("watcher starts");
        Host {
            root,
            client,
            server,
            watch,
        }
    }

    fn save(&self, file: &str, text: &str) {
        std::fs::write(self.root.join(file), text).unwrap();
    }

    /// The first event `pick` accepts.
    fn await_event<T>(&mut self, pick: impl Fn(Event) -> Option<T>) -> T {
        for _ in 0..50 {
            let Some(message) = self.client.next_event(READ).unwrap() else {
                break;
            };
            if let Some(found) = pick(message.event) {
                return found;
            }
        }
        panic!("the expected event never arrived");
    }

    fn await_refusal_log(&mut self) -> Diagnostic {
        self.await_event(|event| match event {
            Event::Log(log) => log.diagnostic,
            _ => None,
        })
    }

    fn await_reloaded(&mut self, file: &str) {
        self.await_event(|event| match event {
            Event::AssetReloaded(data) => data.path.ends_with(file).then_some(()),
            _ => None,
        });
    }

    fn refused(&mut self) -> Vec<RefusedReload> {
        let command = Command::AssetReload(AssetReloadParams { path: None });
        match self.client.call(command).unwrap().body {
            ResponseBody::AssetsReloaded { refused, .. } => refused,
            other => panic!("{other:?}"),
        }
    }

    fn stop(self) {
        drop(self.watch);
        self.server.shutdown_clean();
        let _ = std::fs::remove_dir_all(Path::new(&self.root));
    }
}

#[test]
fn a_broken_save_is_logged_and_listed_until_a_good_one_reloads() {
    let mut host = Host::start("broken");
    host.save("bow.yaml", "format: 1\nkind: weapon\ndamage: heavy\n");

    let logged = host.await_refusal_log();
    assert_eq!(logged.code, code::DOC_SCHEMA_MISMATCH, "{logged}");
    assert!(logged.path.is_some(), "{logged}");
    assert!(logged.to_string().contains("bow.yaml"), "{logged}");
    let refused = host.refused();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].path, "bow.yaml");

    host.save("bow.yaml", "format: 1\nkind: weapon\ndamage: 2.0\n");
    host.await_reloaded("bow.yaml");
    assert!(host.refused().is_empty());
    host.stop();
}

#[test]
fn a_doc_waiting_on_another_loads_when_that_one_is_saved() {
    let mut host = Host::start("retry");
    host.save("hunt.yaml", "format: 1\nkind: quest\nweapon: axe.yaml\n");
    let logged = host.await_refusal_log();
    assert_eq!(logged.code, code::DOC_REFERENCE_UNRESOLVED, "{logged}");
    assert_eq!(host.refused()[0].path, "hunt.yaml");

    host.save("axe.yaml", BOW);
    host.await_reloaded("hunt.yaml");
    assert!(host.refused().is_empty());
    host.stop();
}
