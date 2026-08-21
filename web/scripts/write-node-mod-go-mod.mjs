import { mkdir, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";

const webRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const nodeModules = path.join(webRoot, "node_modules");

await mkdir(nodeModules, { recursive: true });
await writeFile(
  path.join(nodeModules, "go.mod"),
  "module skillmod.local/web-node-modules\n\ngo 1.26\n",
  "utf8",
);
