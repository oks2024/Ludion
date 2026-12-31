# Security policy

## Supported versions

Ludion is pre-1.0. Only the latest `main` is supported.

## Threat model

- The editor is a trusted local tool. Its native commands, including the integrated terminal and
  file access, are not sandboxed.
- The editor asks before it runs anything of a project: the game build, the Generation actions, and
  `claude` or `opencode` in the project's folder. After a yes the project's code runs with your
  rights, and it is not sandboxed. Say yes only to projects you trust.
- A yes is for the folder. Code that changes in it later runs without a new question; only changed
  `claude` and `opencode` settings are asked about again, before a terminal opens. What is behind a
  link among those settings is not compared. The editor is not the only way to run a project:
  `cargo`, `ludion` and your own terminal ask nothing.
- A file a project's content names, or a scene or other document (or an `import` input) you name by
  a path inside the project, is not read through a link that leads out of the project, unless you set
  `LUDION_FOLLOW_LINKS=1`, and the files commands derive are not written through one. Recordings,
  pictures, LUTs, budget and quality files and snapshots you name are not checked. No file of a project sets it for the `ludion`
  program; a game
  started with `cargo run` inside a project also takes variables its `.cargo/config.toml` sets, and
  that program is the project's own code anyway.
- The engine's wire server is unauthenticated. It binds `127.0.0.1:9411` by default; binding another
  address with `--addr` exposes it to that network.

## Reporting a vulnerability

Please use GitHub's private vulnerability reporting on the repository's Security tab. Do not open a
public issue for a vulnerability.
