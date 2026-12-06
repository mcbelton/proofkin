import { createServer, type Server } from "node:http";
import { pathToFileURL } from "node:url";

/** What the service says to `name` (anyone, when it's blank). */
export function greet(name: string): string {
  const who = name.trim() || "world";
  return `Hello, ${who}!`;
}

/** The service: GET /health and GET /hello?name=... answer JSON. */
export function app(): Server {
  return createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    const answer = (status: number, body: unknown) => {
      res.writeHead(status, { "Content-Type": "application/json" });
      res.end(JSON.stringify(body));
    };
    if (req.method === "GET" && url.pathname === "/health") {
      answer(200, { status: "ok" });
    } else if (req.method === "GET" && url.pathname === "/hello") {
      answer(200, { message: greet(url.searchParams.get("name") ?? "") });
    } else {
      answer(404, { error: "not found" });
    }
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const port = Number(process.env.PORT ?? 3000);
  app().listen(port, () => console.log(`Listening on http://localhost:${port}`));
}
