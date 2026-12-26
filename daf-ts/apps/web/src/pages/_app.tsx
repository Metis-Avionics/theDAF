import { type Session } from "next-auth";
import { SessionProvider } from "next-auth/react";
import { type AppType } from "next/app";

// NOTE: the stock create-t3-app scaffold loads the Geist font from
// Google Fonts at build time (`next/font/google`). That fetch fails in
// sandboxed/offline environments (the egress proxy breaks the TLS
// connection), so this starter uses the system font stack instead
// (Tailwind's preflight). To restore Geist, re-add:
//   import { Geist } from "next/font/google";
//   const geist = Geist({ subsets: ["latin"] });
// and wrap the page in <div className={geist.className}>.

import { api } from "~/utils/api";

import "~/styles/globals.css";

const MyApp: AppType<{ session: Session | null }> = ({
  Component,
  pageProps: { session, ...pageProps },
}) => {
  return (
    <SessionProvider session={session}>
      <Component {...pageProps} />
    </SessionProvider>
  );
};

export default api.withTRPC(MyApp);
