// Validates server.json against the vendored MCP Registry schema.
// Run from the repository root, after `npm ci --prefix .github/tools`.
// It lives next to node_modules so that `ajv` resolves.
import { readFileSync } from 'node:fs';
import Ajv from 'ajv';

const read = (path) => JSON.parse(readFileSync(path, 'utf8'));
const schema = read('.github/schemas/server.schema.2025-12-11.json');
const server = read('server.json');

const fail = (message) => {
  console.error(`::error file=server.json::${message}`);
  process.exit(1);
};

if (server.$schema !== schema.$id) {
  fail(`$schema is ${server.$schema}, the vendored schema is ${schema.$id}`);
}
// `uri` is the only format the schema uses, and ajv alone does not know it.
const validate = new Ajv({ allErrors: true, strict: false, validateFormats: false }).compile(schema);
if (!validate(server)) {
  fail(validate.errors.map((e) => `${e.instancePath || '/'} ${e.message}`).join('; '));
}
console.log('server.json is valid');
