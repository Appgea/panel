import { defineConfig } from "vite";

let sessionsActive = false;

export default defineConfig({
  build: {
    rolldownOptions: {
      input: { main: "index.html", pocket: "pocket.html" },
      output: {
        codeSplitting: {
          groups: [
            {
              name: "codemirror",
              test: /node_modules\/(@codemirror|@lezer|crelt|style-mod|w3c-keyname)\//,
            },
          ],
        },
      },
    },
  },
  plugins: [
    {
      name: "panel-defer-reload-during-sessions",
      configureServer(server) {
        server.middlewares.use("/__panel-sessions", (req, res) => {
          if (req.method !== "POST") {
            res.statusCode = 405;
            res.end();
            return;
          }
          let body = "";
          req.on("data", (chunk) => {
            body += chunk;
          });
          req.on("end", () => {
            try {
              sessionsActive = JSON.parse(body || "{}").active === true;
            } catch {
            }
            res.end("ok");
          });
        });
      },
      handleHotUpdate(ctx) {
        if (sessionsActive) {
          ctx.server.config.logger.info(
            `[panel] reload deferred — a terminal session is live (${ctx.file})`,
            { timestamp: true },
          );
          return [];
        }
      },
    },
  ],
});
