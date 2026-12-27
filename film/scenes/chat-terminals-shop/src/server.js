import { createServer } from "node:http";

const port = Number(process.env.PORT ?? 5173);
createServer((_, reply) => reply.end("<h1>Storefront</h1>")).listen(port, () => {
  console.log(`\n  \x1b[32mVITE\x1b[0m ready in 312 ms\n\n  Local: http://localhost:${port}/\n`);
});
