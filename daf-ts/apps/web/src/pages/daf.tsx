import type { GetServerSideProps } from "next";
import Head from "next/head";
import { DataAccessFactory, type QueryResult } from "@metis/daf";

interface DafPageProps {
  posted: { resourceId: string | null; success: boolean };
  firstQuery: QueryResult;
  secondQuery: QueryResult;
}

/**
 * /daf — proves the blank-project starter can import `@metis/daf` and run
 * a DataAccess query server-side. Each page load builds a fresh in-memory
 * DataAccess, posts a fibonacci input, and queries it twice (cache miss,
 * then cache hit). For a live demo backed by shared state, use the `daf`
 * tRPC router instead.
 */
export const getServerSideProps: GetServerSideProps<DafPageProps> = async () => {
  const daf = DataAccessFactory.memory().create();
  const posted = await daf.post({ resourceType: "fibonacci", data: { n: 10 } });
  const resourceId = posted.resourceId ?? "";
  const firstQuery = await daf.query({ resourceId, algorithm: "fib" });
  const secondQuery = await daf.query({ resourceId, algorithm: "fib" });
  return { props: { posted: { resourceId: posted.resourceId ?? null, success: posted.success }, firstQuery, secondQuery } };
};

export default function DafPage({ posted, firstQuery, secondQuery }: DafPageProps) {
  return (
    <>
      <Head>
        <title>theDAF — TypeScript SDK demo</title>
        <meta name="description" content="theDAF TypeScript SDK running in the T3 starter app" />
      </Head>
      <main className="flex min-h-screen flex-col items-center justify-center bg-gradient-to-b from-[#2e026d] to-[#15162c]">
        <div className="container flex flex-col items-center justify-center gap-8 px-4 py-16 text-white">
          <h1 className="text-4xl font-extrabold tracking-tight">theDAF TypeScript SDK</h1>
          <p className="text-lg text-white/80">
            In-memory reference DataAccess, running server-side in the T3 starter.
          </p>
          <pre className="w-full max-w-2xl overflow-auto rounded-xl bg-white/10 p-4 text-sm">
            {JSON.stringify({ posted, firstQuery, secondQuery }, null, 2)}
          </pre>
          <p className="text-sm text-white/60">
            fib(10) = 55 — first query is a cache miss, the second is a cache hit.
          </p>
        </div>
      </main>
    </>
  );
}
