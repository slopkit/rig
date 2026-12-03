# jetlag
`jetlag` shifts the clock that running processes see, without restarting them
(Wall Clock, and with `--monotonic` the monotonic clocks too). Linux x86-64
only.

```sh
jetlag run --offset 30d -- date            # start a command 30 days ahead
jetlag shift --target tree:4242 --offset 30d
jetlag status --target tree:4242
jetlag reset --target tree:4242            # back to real time
```

Without a privilege Jetlag can change only processes it started itself
(`jetlag run`) and their descendants; it needs `CAP_SYS_PTRACE` for anything
else. `jetlag serve` exposes an HTTP API (loopback-only unless it has a
token); point a client at it with `--server URL` or `JETLAG_URL`. `jetlag
--help` lists every operation and Target.

Hunt's Clock Driver uses Jetlag through `HUNT_JETLAG_URLS`.
