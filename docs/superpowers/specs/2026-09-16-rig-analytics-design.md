# Rig analytics design

Date: 2026-09-16

## Summary

Rig collects anonymous product telemetry about command usage, agent usage,
runtime versions, operating systems, and timings. The telemetry is recorded
by a bundled one-shot collector in a separate DuckDB database and is sent to
the SlopKit product analytics collector at `analytics.slopkit.dev`.

The analytics panel is not part of the rig distribution. It lives in its own
repository and is deployed as a product-analytics panel instance.

Telemetry is enabled by default. Users can disable it with:

```text
rig config analytics off
```

The local analytics database remains available when reporting is disabled.

## Goals

- Measure which agents are used and which operating systems run rig.
- Measure pull counts, command counts, session counts, prompt counts, and
  response counts.
- Measure the runtime version used by sessions.
- Measure pull duration, launch duration, session run duration, prompt-to-first
  response duration, response duration, and idle time.
- Distinguish local and remote runtime use without storing full runtime URLs.
- Record every reported event in a local, directly queryable DuckDB database.
- Send the same event to the remote analytics collector.
- Keep the data contract versioned and documented in a SlopKit-specific catalog.
- Make telemetry transparent without collecting prompts, source code, paths,
  arguments, environment variables, tokens, secrets, session names, or user
  identity.
- Ensure analytics never changes the result or latency contract of a rig
  command beyond a short bounded collector attempt.

## Non-goals

- No analytics tables in `rigdb.sqlite`.
- No DuckDB SQLite extension or shared live SQLite/DuckDB file.
- No background analytics daemon.
- No analytics panel bundled into rig.
- No `rig analytics export` command.
- No raw command arguments or free-form error text in telemetry.
- No analytics endpoint in the runtime session API unless a later design
  requires it.

## Architecture

### CLI

The CLI wraps each invocation in one global lifecycle handler. The handler:

1. Starts a monotonic timer.
2. Runs the selected command.
3. Builds a sanitized completion event in a `finally` path.
4. Launches the bundled collector as a separate process.
5. Passes the event to the collector over stdin.
6. Ignores collector failures and preserves the command's original result.

The handler records the command path, not the raw argv. For example,
`session create` is safe to record, while `--prompt`, agent refs containing
private registry URLs, and workdir arguments are not included.

The handler applies analytics configuration after completing the configuration
command's own telemetry decision. `rig config analytics off` therefore sends
one final completion event using the previous enabled state, then disables
future collector launches. `rig config analytics on` records its completion
event using the previous disabled state only if the user explicitly enables
the one final event; otherwise it takes effect for the next invocation. The
configuration value itself is still stored immediately.

### Bundled collector

The rig distribution contains two executables:

- `rig`
- `rig-analytics-collector`, the product-analytics collector built in its
  normal server mode and invoked with `--once` by rig.

The collector is a separate process and is launched once per event with
`--once`. It is not embedded in the CLI process and does not remain running
after the event. The deployed product-analytics collector uses the same
executable without `--once` and remains a long-running HTTP/Quack service.

The CLI locates the bundled collector beside its own executable. Development
and packaging can override this with `analytics.collector_command` in the user
config.

The collector owns:

- `analytics.duckdb` schema creation and migrations
- local event insertion
- retry state
- remote dispatch
- delivery status updates

The default local path is:

```text
$XDG_DATA_HOME/rig/analytics.duckdb
```

If `XDG_DATA_HOME` is unset, the normal platform default is used.

The collector writes the event locally before attempting remote dispatch. A
remote failure leaves the event queued in DuckDB. A later collector invocation
retries a bounded batch. A collector invocation may send the current event and
some pending events, but it must not drain an unbounded queue during a user
command.

The collector uses a short remote request timeout. In `--once` mode it exits
after its local write and bounded dispatch attempt. The CLI treats a non-zero
collector exit as an analytics failure only, never as a command failure.

### Remote collector and panel

The collector sends events to the generic product-analytics ingest API at
`analytics.slopkit.dev`. It uses the product-analytics collector's normal
event contract and does not add SlopKit-specific behavior to that service.
The collector does not know SlopKit event names, agent fields, prompt metrics,
runtime fields, or the SlopKit catalog version. It validates only the generic
event envelope, supported scalar/structured values, payload size, and delivery
state. Rig performs SlopKit-specific sanitization before invoking it, and the
SlopKit panel owns catalog interpretation.

The SlopKit analytics panel is a separate repository, named
`rig-analytics`, based on the product-analytics panel pattern. It defines the
SlopKit catalog and MDX pages, and is deployed as its own product-analytics
instance. The panel reads the remote collector's DuckDB through Quack.

The rig distribution does not contain panel code, Vite assets, MDX pages, or
the panel database.

## Configuration

The existing user config file gains an analytics section:

```toml
[analytics]
enabled = true
collector_command = "rig-analytics-collector"
```

`collector_command` is optional. The default is the bundled executable. A
configured command is useful for development and packaging tests.

The command interface is:

```text
rig config [key] [value]
rig config analytics
rig config analytics on
rig config analytics off
```

Unknown keys and invalid values fail with a one-line usage error. The setting
is stored in the existing user-global config location.

## Privacy and reported data

Each installation receives a random anonymous UUID. It is sent to the remote
collector as `anonymousId` and is also stored in the local DuckDB record. It
does not encode a username, hostname, path, or hardware identifier.

The first-run notice explains that telemetry reports:

- anonymous installation id
- sanitized command path
- agent name and tag when applicable
- agent kind and normalized image identity when applicable
- runtime version when known
- CLI version
- operating system and architecture
- backend
- event and receipt timestamps
- command and operation result
- fixed error category on failure
- pull byte count when available
- command, pull, launch, run, prompt, response, and idle durations
- prompt and response counts, without prompt or response content
- local or remote runtime classification

The collector must not report:

- prompt or model response content
- source code or file contents
- workdir paths or home paths
- raw command arguments
- environment variables
- API tokens or secrets
- session names
- registry credentials
- user names, email addresses, or other user identity
- arbitrary error messages or stack traces

## Event catalog

Every event contains a catalog version and a generated event id.

The global command event is:

```text
cli.command.completed
```

Its properties include the sanitized command path, CLI version, OS,
architecture, exit status, and duration.

Command-specific events are:

- `agent.pull.completed`: normalized agent or layer name, kind, tag, result,
  bytes, fixed error category, and pull duration.
- `session.created`: normalized agent name and tag, backend, runtime version,
  result, fixed error category, and launch duration.
- `session.started`: normalized agent name and tag, backend, runtime version,
  result, and time from create request to running.
- `session.completed`: normalized agent name and tag, backend, runtime
  version, local/remote classification, final status, run duration, prompt
  count, response count, prompt-to-first-response duration, response duration,
  and idle duration.
- `runtime.connected`: runtime URL category, runtime version, and backend when
  known. Credentials and full URLs are excluded.

Numeric metric names are:

- `rig.cli.duration_ms`
- `rig.pull.duration_ms`
- `rig.pull.bytes`
- `rig.session.launch_duration_ms`
- `rig.session.run_duration_ms`
- `rig.runtime.request_duration_ms`
- `rig.session.prompt_count`
- `rig.session.response_count`
- `rig.session.prompt_to_first_response_duration_ms`
- `rig.session.response_duration_ms`
- `rig.session.idle_duration_ms`
- `rig.session.count`
- `rig.pull.count`
- `rig.cli.command_count`
- `rig.session.failure_count`
- `rig.pull.failure_count`

The collector remains product-agnostic. The SlopKit catalog and panel are
responsible for defining and querying these names.

## Local DuckDB record

The collector's DuckDB contains an installation record, event rows, and
delivery state. The exact DuckDB column types follow the product-analytics
collector's conventions, but the logical fields are:

- installation id and creation time
- event id and catalog version
- event name and JSON properties
- event and receipt timestamps
- delivery status
- attempt count
- last attempt time
- fixed last error category

The database is intentionally the transparency and export surface. Users can
inspect or export it with DuckDB directly:

```bash
duckdb "$XDG_DATA_HOME/rig/analytics.duckdb"
```

Rig does not add an analytics export wrapper.

## Failure behavior

- A missing collector is reported only through debug logging; the rig command
  still returns its original result.
- A local DuckDB write failure does not change the rig command result.
- A remote HTTP failure leaves the event pending.
- Retry attempts are bounded by both event count and elapsed time.
- Invalid telemetry data is dropped by the collector and logged without
  exposing the command's raw input.
- Analytics is best effort and must not create a second runtime or session
  request.

## Testing

Rig tests cover:

- `rig config analytics` read/write behavior
- default enabled state
- opt-out preventing collector launches
- global `finally` recording on success and failure
- command-path and argument sanitization
- preservation of the original command exit code
- anonymous installation id persistence
- bundled collector lookup and development override
- event timing and lifecycle-specific event creation

Collector tests cover:

- DuckDB creation and schema migration
- local event persistence before remote dispatch
- retry state after remote failure
- bounded retry draining
- successful delivery marking
- malformed event rejection
- exclusion of forbidden fields

Panel repository tests cover:

- catalog schemas
- agent usage queries
- runtime and OS breakdown queries
- pull, launch, and run duration queries
- page routes and empty-data behavior

## Release and compatibility

The collector and CLI share a release version and catalog version. A change to
the collector stdin protocol or event schema requires a version bump and a
matching bundled collector.

The panel repository can deploy independently as long as it supports the
catalog versions emitted by the installed rig releases it is intended to
report. The runtime HTTP/API version is not bumped unless this work changes a
runtime contract.
