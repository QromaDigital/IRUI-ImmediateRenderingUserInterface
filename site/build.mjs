import { mkdir, copyFile, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const output = "target/pages";
await mkdir(join(output, "images"), {recursive:true});
for (const file of ["style.css", "site.js", "Pixelify-LICENSE.txt", "pixelify-sans-latin-700-normal.woff2"]) {
  await copyFile(join("site", file), join(output, file));
}
for (const image of ["icon.svg", "studio-dark.png"]) {
  await copyFile(join("docs/images", image), join(output, "images", image));
}
const html = await readFile("site/index.html", "utf8");
await writeFile(join(output, "index.html"), html.replaceAll("../docs/images/", "images/"));
await writeFile(join(output, ".nojekyll"), "");
