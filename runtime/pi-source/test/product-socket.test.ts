// Credential-free product provider against a local stub on a Unix socket.
// No live provider, no DNS, and no credential file.
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { createModels } from '@earendil-works/pi-ai/models';
import { PRODUCT_MODEL, PRODUCT_PROVIDER, productProvider, productSocketFetch } from '../src/product-child.ts';

const sse = [
  'data: {"id":"stub","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"stub-done"},"finish_reason":null}]}',
  '',
  'data: {"id":"stub","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}',
  '',
  'data: [DONE]',
  '',
].join('\n');

test('product provider drives a local stub through the socket without credentials', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-'));
  const socketPath = join(directory, 'endpoint.sock');
  const secret = 'sk-do-not-send';
  const previousKey = process.env.OPENAI_API_KEY;
  const previousBase = process.env.OPENAI_BASE_URL;
  process.env.OPENAI_API_KEY = secret;
  process.env.OPENAI_BASE_URL = 'http://model.example.invalid/v1';
  let raw = '';
  const server = createServer(socket => {
    const chunks: Buffer[] = [];
    socket.on('data', chunk => chunks.push(chunk));
    socket.on('end', () => {
      raw = Buffer.concat(chunks).toString('utf8');
      const body = Buffer.from(sse);
      socket.end(`HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: ${body.length}\r\nConnection: close\r\n\r\n${sse}`);
    });
  });
  await new Promise<void>(resolve => server.listen(socketPath, resolve));
  try {
    const models = createModels();
    const provider = productProvider(socketPath);
    models.setProvider(provider);
    assert.equal(provider.id, PRODUCT_PROVIDER);
    assert.notEqual(provider.id, 'faux');
    const model = models.getModel(PRODUCT_PROVIDER, PRODUCT_MODEL);
    assert.ok(model);
    const prompt = 'switchyard.work-brief.v1 stub objective';
    const message = await models.completeSimple(model, {
      messages: [{ role: 'user', content: prompt, timestamp: 1 }],
    });
    assert.equal(message.stopReason, 'stop');
    const text = message.content.find(part => part.type === 'text');
    assert.equal(text && text.type === 'text' ? text.text : '', 'stub-done');
    assert.match(raw, /^POST \/v1\/chat\/completions HTTP\/1\.1/);
    assert.match(raw, /"stream"\s*:\s*true/);
    assert.match(raw, /authorization: Bearer unused/i);
    assert.equal(raw.includes(secret), false);
    assert.equal(raw.includes('model.example.invalid'), false);
    assert.equal(raw.includes(prompt), true);
  } finally {
    if (previousKey === undefined) delete process.env.OPENAI_API_KEY;
    else process.env.OPENAI_API_KEY = previousKey;
    if (previousBase === undefined) delete process.env.OPENAI_BASE_URL;
    else process.env.OPENAI_BASE_URL = previousBase;
    await new Promise<void>(resolve => server.close(() => resolve()));
    rmSync(directory, { recursive: true, force: true });
  }
});

test('OPENAI_API_KEY and OPENAI_BASE_URL do not change the product request', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-env-'));
  const socketPath = join(directory, 'endpoint.sock');
  const secret = 'sk-env-must-not-appear';
  const base = 'http://model.example.invalid/v9';
  const previousKey = process.env.OPENAI_API_KEY;
  const previousBase = process.env.OPENAI_BASE_URL;
  process.env.OPENAI_API_KEY = secret;
  process.env.OPENAI_BASE_URL = base;
  let raw = '';
  const server = createServer(socket => {
    const chunks: Buffer[] = [];
    socket.on('data', chunk => chunks.push(chunk));
    socket.on('end', () => {
      raw = Buffer.concat(chunks).toString('utf8');
      const body = Buffer.from(sse);
      socket.end(`HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: ${body.length}\r\nConnection: close\r\n\r\n${sse}`);
    });
  });
  await new Promise<void>(resolve => server.listen(socketPath, resolve));
  try {
    const models = createModels();
    models.setProvider(productProvider(socketPath));
    const model = models.getModel(PRODUCT_PROVIDER, PRODUCT_MODEL);
    assert.ok(model);
    await models.completeSimple(model, { messages: [{ role: 'user', content: 'env pin', timestamp: 1 }] });
    assert.match(raw, /^POST \/v1\/chat\/completions HTTP\/1\.1/);
    assert.match(raw, /"model"\s*:\s*"grok-4\.7"/);
    assert.match(raw, /authorization: Bearer unused/i);
    assert.equal(raw.includes(secret), false);
    assert.equal(raw.includes('model.example.invalid'), false);
    assert.equal(raw.includes('/v9'), false);
  } finally {
    if (previousKey === undefined) delete process.env.OPENAI_API_KEY;
    else process.env.OPENAI_API_KEY = previousKey;
    if (previousBase === undefined) delete process.env.OPENAI_BASE_URL;
    else process.env.OPENAI_BASE_URL = previousBase;
    await new Promise<void>(resolve => server.close(() => resolve()));
    rmSync(directory, { recursive: true, force: true });
  }
});

async function heldResponse(socketPath: string, write: (socket: import('node:net').Socket) => void): Promise<void> {
  const server = createServer(socket => {
    socket.on('data', () => {});
    socket.on('end', () => write(socket));
  });
  await new Promise<void>(resolve => server.listen(socketPath, resolve));
  try {
    const response = await productSocketFetch(socketPath)('http://127.0.0.1/v1/chat/completions', {
      method: 'POST', body: '{}', headers: { 'content-type': 'application/json' },
    });
    const reader = response.body!.getReader();
    const started = Date.now();
    let rejected = false;
    try {
      for (;;) {
        if (Date.now() - started > 1000) throw new Error('read hung');
        const step = await reader.read();
        if (step.done) break;
      }
    } catch (error) {
      if (error instanceof Error && error.message === 'read hung') throw error;
      rejected = true;
    }
    assert.equal(rejected, true);
    assert.ok(Date.now() - started < 1000, `read stayed pending for ${Date.now() - started}ms`);
  } finally {
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
}

test('a chunked body cut mid-chunk makes read reject promptly', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-cut-'));
  const socketPath = join(directory, 'endpoint.sock');
  try {
    await heldResponse(socketPath, socket => {
      socket.write('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n');
      setTimeout(() => {
        socket.write('10\r\nhel');
        socket.end();
      }, 20);
    });
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('a socket reset mid-body makes read reject promptly', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-reset-'));
  const socketPath = join(directory, 'endpoint.sock');
  try {
    await heldResponse(socketPath, socket => {
      socket.write('HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial');
      setTimeout(() => socket.destroy(), 20);
    });
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

async function settleWithin<T>(promise: Promise<T>, ms: number): Promise<{ value?: T; error?: unknown }> {
  let timer: NodeJS.Timeout | undefined;
  const timeout = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error('fetch stayed pending')), ms);
  });
  try {
    return { value: await Promise.race([promise, timeout]) };
  } catch (error) {
    if (error instanceof Error && error.message === 'fetch stayed pending') throw error;
    return { error };
  } finally {
    clearTimeout(timer);
  }
}

async function oneReply(head: string, hold: boolean): Promise<{ value?: Response; error?: unknown }> {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-status-'));
  const socketPath = join(directory, 'endpoint.sock');
  const open = new Set<import('node:net').Socket>();
  const server = createServer(socket => {
    open.add(socket);
    socket.on('data', () => {});
    socket.on('end', () => {
      // `hold` keeps the connection open after the head, as a keep-alive peer would.
      if (hold) socket.write(head);
      else socket.end(head);
    });
  });
  await new Promise<void>(resolve => server.listen(socketPath, resolve));
  try {
    return await settleWithin(productSocketFetch(socketPath)('http://127.0.0.1/v1/chat/completions', {
      method: 'POST', body: '{}', headers: { 'content-type': 'application/json' },
    }), 1000);
  } finally {
    for (const socket of open) socket.destroy();
    await new Promise<void>(resolve => server.close(() => resolve()));
    rmSync(directory, { recursive: true, force: true });
  }
}

test('a bodyless 204, 205 or 304 reply resolves fetch with a null body', async () => {
  for (const [status, reason] of [[204, 'No Content'], [205, 'Reset Content'], [304, 'Not Modified']] as const) {
    for (const hold of [false, true]) {
      const { value, error } = await oneReply(`HTTP/1.1 ${status} ${reason}\r\nX-Stub: ${status}\r\n\r\n`, hold);
      assert.equal(error, undefined, `${status} hold=${hold}: ${String(error)}`);
      assert.ok(value);
      assert.equal(value.status, status);
      assert.equal(value.headers.get('x-stub'), String(status));
      assert.equal(value.body, null);
    }
  }
});

test('a reply status Response cannot represent rejects fetch', async () => {
  for (const head of ['HTTP/1.1 101 Switching Protocols\r\n\r\n', 'HTTP/1.1 600 Nope\r\nContent-Length: 0\r\n\r\n']) {
    const { value, error } = await oneReply(head, true);
    assert.equal(value, undefined, head);
    assert.ok(error instanceof Error, head);
  }
});

test('a 204 reply ends the model call with an error instead of a hang', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'sy-product-204-'));
  const socketPath = join(directory, 'endpoint.sock');
  const open = new Set<import('node:net').Socket>();
  const server = createServer(socket => {
    open.add(socket);
    socket.on('data', () => {});
    socket.on('end', () => socket.write('HTTP/1.1 204 No Content\r\n\r\n'));
  });
  await new Promise<void>(resolve => server.listen(socketPath, resolve));
  try {
    const models = createModels();
    models.setProvider(productProvider(socketPath));
    const model = models.getModel(PRODUCT_PROVIDER, PRODUCT_MODEL);
    assert.ok(model);
    const { value, error } = await settleWithin(models.completeSimple(model, {
      messages: [{ role: 'user', content: 'switchyard.work-brief.v1 stub objective', timestamp: 1 }],
    }), 2000);
    assert.equal(error, undefined);
    assert.equal(value?.stopReason, 'error');
  } finally {
    for (const socket of open) socket.destroy();
    await new Promise<void>(resolve => server.close(() => resolve()));
    rmSync(directory, { recursive: true, force: true });
  }
});
