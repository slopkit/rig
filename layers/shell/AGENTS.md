# shell layer
`rig shell` runs `/bin/bash -i` from the session root; this layer is what puts that bash there.

Keep CPython off this layer: session roots stay small, and an agent that needs Python lists it on its own `packages`.
