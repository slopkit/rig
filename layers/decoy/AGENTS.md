# decoy
`decoy` is a DNS server and HTTP(S) proxy that answers third-party traffic
(say `api.stripe.com`) with Rules registered at runtime, and records every call
in a Call Journal. The product is not changed.

```sh
decoy serve --intercept api.stripe.com &          # control API on 127.0.0.1:7411
curl -s -X POST 127.0.0.1:7411/rules -d '{"host":"api.stripe.com","respond":{"status":200,"json":{"id":"pi_1"}}}'
decoy run -- curl https://api.stripe.com/v1/charges   # proxy and CA trust set for the command
```

`decoy serve --help` lists every flag; the control API (hosts, rules, calls) is
documented in the decoy repository's `docs/api.md`. Handlers (code that
answers) use the `@slopkit/decoy` SDK, at `$DECOY_SDK`. A product that does not
list it in `package.json` can link it: `ln -s "$DECOY_SDK" node_modules/@slopkit/decoy`.
A Rule Host needs node, bun or deno on the path (the `node` layer has node and
bun); `--handler-mode embedded` needs none.

Hunt's Stubs use Decoy through `DECOY_URL`.
