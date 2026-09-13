# SlopKit Rig

Rig composes agent images from layers. The runtime runs sessions of those images.

## Language

**Session**:
A named, addressable run of an agent image on a backend (`nix` or `firecracker`).
_Avoid_: job, container, VM

**Session turn**:
One queued prompt on a session: user chunk, harness run, streamed updates, complete. FIFO per session id. The user chunk lands when the turn starts, not when it is accepted.
_Avoid_: harness run, work, supervisor turn

**Work**:
The payload a turn delivers to the harness: a prompt and an optional event.
_Avoid_: message, job body
