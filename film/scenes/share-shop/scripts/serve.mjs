// Serves on PORT; HOSTS=local turns other names away, as Vite does until they are allowed.
import { createServer } from "node:http";

const port = Number(process.env.PORT);
const localOnly = process.env.HOSTS === "local";

createServer((request, response) => {
	if (localOnly && !request.headers.host?.startsWith("localhost")) {
		response.writeHead(403, { "content-type": "text/plain" });
		response.end("Blocked request. Add this host to `server.allowedHosts` in vite.config.js.");
		return;
	}
	response.end("Storefront");
}).listen(port, "127.0.0.1", () => console.log(`\n  VITE ready in 312 ms\n\n  Local: http://localhost:${port}/\n`));
