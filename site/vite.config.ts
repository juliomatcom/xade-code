import { readFileSync } from "node:fs";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// The phone page (/remote) is built for the desktop version in the same commit.
const XADE_VERSION =
  readFileSync(new URL("../apps/desktop/Cargo.toml", import.meta.url), "utf8").match(/^version = "([^"]+)"/m)?.[1] ?? "0.0.0";

const LOCALE_PREFIX = /^\/(?:es|pl|zh-tw)(\/.*)?$/i;

// In dev, localized URLs like `/es/local-ai/` have no separate HTML file on disk (prerender.mjs
// generates them at build time). Rewrite the internal request to the unprefixed page entry while
// keeping the browser URL intact so `localeFromPath()` renders the requested language.
function localeDevRewrite(): Plugin {
  return {
    name: "locale-dev-rewrite",
    configureServer(server) {
      server.middlewares.use((req, _res, next) => {
        if (!req.url) return next();
        const [pathname, query] = req.url.split("?");
        const match = pathname.match(LOCALE_PREFIX);
        if (match && !/\.[a-z0-9]+$/i.test(pathname)) {
          const rest = match[1] || "/";
          const target = rest.endsWith("/") ? `${rest}index.html` : `${rest}/index.html`;
          req.url = query ? `${target}?${query}` : target;
        }
        next();
      });
    },
  };
}

export default defineConfig(({ isSsrBuild }) => ({
  plugins: [localeDevRewrite(), react(), tailwindcss()],
  define: { __XADE_VERSION__: JSON.stringify(XADE_VERSION) },
  // One HTML entry per page; the SSR build takes its entry from the command line.
  build: isSsrBuild
    ? {}
    : {
        rollupOptions: {
          input: ["index.html", "t3-code-alternative/index.html", "shared-memory/index.html", "rewind/index.html", "schedules/index.html", "teams/index.html", "local-ai/index.html", "computer-use/index.html", "evaluation-and-proof/index.html", "privacy/index.html", "terms/index.html", "remote/index.html"],
        },
      },
}));
