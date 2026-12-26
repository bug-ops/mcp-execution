import { registerHooks } from 'node:module';
import net from 'node:net';
import { join } from 'node:path';
import { Duplex, Readable } from 'node:stream';
import { pathToFileURL } from 'node:url';

const SERVERS_DIR = __SERVERS_DIR__;
const HELPERS_SOURCE = __HELPERS_SOURCE__;
const HELPER_ENV = __HELPER_ENV__;
const HELPER_TOKEN_ENV = __HELPER_TOKEN_ENV__;
const CHANNEL_KEY = __CHANNEL_KEY__;
const PROTOCOL_VERSION = __PROTOCOL_VERSION__;
const HELPERS_URL = 'mcp:helpers';

function serverIdIsSafe(id) {
  return id.length > 0 && id !== '.' && id !== '..' && !/[\\/\0]/.test(id);
}

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!specifier.startsWith('mcp:')) {
      return nextResolve(specifier, context);
    }
    if (specifier === HELPERS_URL) {
      return { url: HELPERS_URL, format: 'module', shortCircuit: true };
    }
    const id = specifier.slice('mcp:'.length);
    if (!serverIdIsSafe(id)) {
      throw new Error(`invalid server import ${JSON.stringify(specifier)}`);
    }
    return nextResolve(pathToFileURL(join(SERVERS_DIR, id, 'index.ts')).href, context);
  },
  load(url, context, nextLoad) {
    if (url === HELPERS_URL) {
      return { format: 'module', source: HELPERS_SOURCE, shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});

function openChannel(descriptor) {
  if (descriptor === 'fd:0') {
    return new net.Socket({ fd: 0, readable: true, writable: true });
  }
  if (descriptor.startsWith('pipe:')) {
    return net.connect(descriptor.slice('pipe:'.length));
  }
  throw new Error('unsupported helper channel descriptor');
}

// The id that opens a request or response line, and the bytes after it.
function splitId(line) {
  const match = /^\{"id":(\d+)/.exec(line.toString('latin1', 0, 32));
  return match && { id: Number(match[1]), rest: line.subarray(match[0].length) };
}

function withId(id, rest) {
  return Buffer.concat([Buffer.from(`{"id":${id}`), rest]);
}

// Every bridge copy numbers ids from 1 and awaits the hello, so each reader gets its own view.
function shareChannel(socket) {
  const views = new Set();
  const holders = new Set(); // views with a call pending
  const routes = new Map(); // wire id -> { view, id }
  let hello;
  let partial = [];
  let reading = false;

  function hold(view, active) {
    if (active) holders.add(view);
    else holders.delete(view);
    if (holders.size > 0) socket.ref();
    else socket.unref();
  }

  function deliver(line) {
    const head = splitId(line);
    const route = head && routes.get(head.id);
    if (route) {
      routes.delete(head.id);
      if (views.has(route.view)) route.view.push(withId(route.id, head.rest));
      return;
    }
    // Id 0 rejects a line the helper could not process, and concerns every view.
    if (head && head.id !== 0) return;
    if (!head) hello ??= line;
    for (const view of views) view.push(line);
  }

  function onData(chunk) {
    let start = 0;
    for (let end; (end = chunk.indexOf(0x0a, start)) !== -1; start = end + 1) {
      partial.push(chunk.subarray(start, end + 1));
      deliver(Buffer.concat(partial));
      partial = [];
    }
    if (start < chunk.length) partial.push(chunk.subarray(start));
  }

  // One write is one request line.
  function send(view, line, callback) {
    const head = splitId(line);
    if (!head) return socket.write(line, callback);
    let wireId = head.id;
    while (routes.has(wireId)) wireId += 1;
    routes.set(wireId, { view, id: head.id });
    return socket.write(wireId === head.id ? line : withId(wireId, head.rest), callback);
  }

  socket.on('error', (error) => {
    for (const view of views) view.destroy(error);
  });
  socket.on('close', () => {
    for (const view of views) view.destroy();
  });

  return function openView() {
    const view = new Duplex({
      read() {},
      write(chunk, _encoding, callback) {
        send(view, chunk, callback);
      },
      // Destroying a view destroys the channel, for every view.
      destroy(error, callback) {
        views.delete(view);
        hold(view, false);
        socket.destroy();
        callback(error);
      },
    });
    view.ref = () => hold(view, true);
    view.unref = () => hold(view, false);
    // The bridge attaches its own listeners; until then a transport error must not crash node.
    view.on('error', () => {});
    if (socket.destroyed) {
      view.destroy();
      return view;
    }
    views.add(view);
    if (hello) view.push(hello);
    if (!reading) {
      reading = true;
      socket.on('data', onData);
    }
    return view;
  };
}

function emptyStdin() {
  const stream = new Readable({
    read() {
      this.push(null);
    },
  });
  stream.isTTY = false;
  return stream;
}

function claimHelperChannel(descriptor) {
  const socket = openChannel(descriptor);
  const openView = shareChannel(socket);
  const hello = { v: PROTOCOL_VERSION };
  const token = process.env[HELPER_TOKEN_ENV];
  if (token !== undefined) {
    hello.token = token;
  }
  socket.write(`${JSON.stringify(hello)}\n`);
  // An idle channel must not keep node alive; a view refs it while a call is pending.
  socket.unref();
  Object.defineProperty(globalThis, Symbol.for(CHANNEL_KEY), { configurable: true, get: openView });

  let stdin;
  Object.defineProperty(process, 'stdin', {
    configurable: true,
    enumerable: true,
    get() {
      stdin ??= emptyStdin();
      return stdin;
    },
  });
  delete process.env[HELPER_ENV];
  delete process.env[HELPER_TOKEN_ENV];
}

const helperDescriptor = process.env[HELPER_ENV];
if (helperDescriptor !== undefined) {
  claimHelperChannel(helperDescriptor);
}
