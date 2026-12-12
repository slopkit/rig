# hunt
`hunt` runs Gherkin end-to-end tests for a deployed product. Load the `hunt`
skill before you write or change a Feature or a Step definition, and run
`hunt explore` before you write a Scenario.

The Step SDK is at `$HUNT_SDK`. A product that does not list `@slopkit/hunt` in
`package.json` can link it: `ln -s "$HUNT_SDK" node_modules/@slopkit/hunt`.

Stubs need Decoy and Clock Shifts need Jetlag in the product's Environment
(`DECOY_URL`, `HUNT_JETLAG_URLS`). Their CLIs are in the `decoy` and `jetlag`
layers, which the `hunt` agent includes; this layer does not.
