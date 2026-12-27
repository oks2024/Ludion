Saves written by the last engine that built sculpts, with built-in components only: a suspended
run and a checkpoint file, each of a scene with a cube (`plain`) and with a sculpt (`sculpt`).
The ignored test `run_save_drift::write_save_fixtures` wrote them.

Never rewrite them: a newer engine's save proves nothing about loading an older one's.
