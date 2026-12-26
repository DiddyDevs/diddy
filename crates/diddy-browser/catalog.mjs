// Run at image build time, on components reviewed by the operator. jco's
// generated bindings run on the application origin, so never serve uploads.
import {execFileSync} from "node:child_process";
import {mkdirSync, readFileSync, readdirSync, writeFileSync} from "node:fs";
import {join} from "node:path";
const [source, output] = process.argv.slice(2);
const catalog = [];
for (const name of readdirSync(source).filter(name => name.endsWith(".json")).sort()) {
  const manifest = JSON.parse(readFileSync(join(source,name), "utf8"));
  const {id} = manifest;
  if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(id) || name !== id+".json" || manifest.entry !== id+".wasm") {
    throw new Error("Expected matching plugin id, id.json and id.wasm");
  }
  const dir = join(output,id);
  mkdirSync(dir, {recursive:true});
  execFileSync("node_modules/.bin/jco", ["transpile",join(source,manifest.entry),"--instantiation","sync","-o",dir]);
  const files = readdirSync(dir).filter(file => file.endsWith(".wasm"));
  catalog.push({manifest,files});
}
writeFileSync(join(output,"catalog.json"),JSON.stringify(catalog));
