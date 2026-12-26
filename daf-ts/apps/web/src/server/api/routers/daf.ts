import { z } from "zod";
import { DataAccessFactory } from "@metis/daf";

import { createTRPCRouter, publicProcedure } from "~/server/api/trpc";

/**
 * theDAF tRPC router — the starter's demo surface for the `@metis/daf` SDK.
 *
 * Uses a module-level in-memory DataAccess (the reference implementation).
 * That is demo-only: every server restart resets it, and it is shared
 * across requests. Production apps replace it with a DataAccess backed by
 * the HTTP transport (`DafHttpClient`) or the FFI transport once the
 * native binding lands.
 */
const daf = DataAccessFactory.memory().create();

export const dafRouter = createTRPCRouter({
  query: publicProcedure
    .input(z.object({ resourceId: z.string(), algorithm: z.string().optional() }))
    .query(async ({ input }) => {
      return daf.query({ resourceId: input.resourceId, algorithm: input.algorithm ?? null });
    }),

  post: publicProcedure
    .input(z.object({ resourceType: z.string(), data: z.record(z.string(), z.unknown()) }))
    .mutation(async ({ input }) => {
      return daf.post({ resourceType: input.resourceType, data: input.data });
    }),

  fib: publicProcedure
    .input(z.object({ n: z.number().int().min(0) }))
    .query(async ({ input }) => {
      const posted = await daf.post({ resourceType: "fibonacci", data: { n: input.n } });
      if (!posted.success || !posted.resourceId) return posted;
      return daf.query({ resourceId: posted.resourceId, algorithm: "fib" });
    }),
});
