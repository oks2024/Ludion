//! One integration-test program for the crate, so the shared code compiles once. A new
//! `tests/*.rs` must be declared here (`lists-in-step` fails otherwise). Apart: `sweep_alloc`
//! and `blob_damage` (each its own global allocator), `thrust_threads`, `solver_pool_progress` and
//! `thrust_bench`.
//! Filter one file with `cargo nextest run -p ludion-physics --test it -E 'test(/^motor::/)'`.

mod common;
#[path = "common/ragdoll.rs"]
mod ragdoll;

mod blob_live;
mod carry_anchor;
mod churn;
mod compound;
mod contact_material;
mod contacts;
mod far_extent;
mod forces;
mod game_scale;
mod impulse;
mod joint_motor;
mod joint_zero;
mod joints;
mod layers;
mod live_edit;
mod mesh;
mod motor;
mod motor_body;
mod motor_carry;
mod motor_constraint;
mod motor_far;
mod motor_ignore;
mod motor_lying;
mod motor_own_children;
mod motor_posture;
mod motor_push;
mod motor_resize;
mod motor_suspend;
mod pair_census;
mod pile;
mod queries;
mod query_layers;
mod ragdoll_settle;
mod ragdoll_sleep;
mod rebuild;
mod sensors;
mod solids;
mod static_bodies;
mod surface;
mod surface_faces;
mod surface_overlays;
mod surface_parts;
mod surface_surround;
mod surface_tags;
mod sweep;
mod system_panic;
mod teleport;
mod thrust_contacts;
mod thrust_motor;
mod thrust_moving;
mod thrust_review;
mod thrust_seams;
mod thrust_spring;
mod thrust_subtree;
mod thrust_towed;
mod time_scale;
mod wireframe;
