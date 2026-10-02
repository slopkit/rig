import { z } from "zod";

export const workdirSpecSchema = z.discriminatedUnion("kind", [
  z
    .object({
      kind: z.literal("host"),
      path: z.string(),
    })
    .strict(),
  z
    .object({
      kind: z.literal("clone"),
      url: z.string(),
      ref: z.string().optional(),
    })
    .strict(),
  z
    .object({
      kind: z.literal("persistent"),
      name: z.string(),
    })
    .strict(),
]);

export type WorkdirSpec = z.infer<typeof workdirSpecSchema>;

export const createSessionBodySchema = z
  .object({
    name: z.string().optional(),
    image: z.string().optional(),
    agent: z.string().min(1),
    backend: z.enum(["nix", "firecracker"]).optional(),
    work: z
      .object({
        prompt: z.string().optional(),
        event: z.unknown().optional(),
      })
      .strict()
      .optional(),
    workdir: workdirSpecSchema.optional(),
    env: z.record(z.string(), z.string()).optional(),
  })
  .strict();

export type CreateSessionBody = z.infer<typeof createSessionBodySchema>;

export const jsonRpcRequestSchema = z
  .object({
    jsonrpc: z.literal("2.0"),
    id: z.union([z.string(), z.number(), z.null()]).optional(),
    method: z.string(),
    params: z.unknown().optional(),
  })
  .strict();
