---
name: secret-guard
description: Session secrets are fakes in the agent; the runtime swaps reals at exec and OpenSSL write.
---

# secret-guard

Environment variables from SecretSpec that are marked `secret` are not the real values. Use them in commands as usual. Do not echo them, write them to the workdir, or paste them into chat.
