import assert from "node:assert/strict";
import test from "node:test";

import xberg from "@xberg-io/xberg";

async function bounded(promise, label) {
  let timer;
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} did not finish`)), 10_000);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

test("extract rejects with its AbortSignal reason before the in-flight callback returns", async () => {
  const name = "test-abort-signal-extractor";
  const mimeType = "text/plain";
  const input = {
    kind: xberg.ExtractInputKind.Bytes,
    bytes: new TextEncoder().encode("test input"),
    filename: "abort-signal.txt",
    mimeType,
  };
  const config = { useCache: false };
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const callbackReturned = Promise.withResolvers();
  let callbackExited = false;
  const controller = new AbortController();
  const reason = new Error("caller stopped extraction");
  let calls = 0;

  xberg.registerDocumentExtractor({
    name: () => name,
    version: () => "1.0.0",
    initialize() {},
    shutdown() {},
    supportedMimeTypes: () => [mimeType],
    priority: () => 100,
    async extract() {
      calls += 1;
      if (calls === 1) {
        entered.resolve();
        try {
          await release.promise;
        } finally {
          callbackExited = true;
          callbackReturned.resolve();
        }
      }
      return { content: "callback result", mimeType };
    },
  });

  try {
    await bounded(
      assert.rejects(xberg.extract(input, config, AbortSignal.abort(reason)), (error) => error === reason),
      "pre-aborted extraction",
    );
    assert.equal(calls, 0);

    const outcome = xberg.extract(input, config, controller.signal).then(
      (value) => ({ value }),
      (error) => ({ error }),
    );
    await bounded(
      Promise.race([
        entered.promise,
        outcome.then(({ error }) => {
          throw new Error("extraction settled before reaching the callback", { cause: error });
        }),
      ]),
      "extractor callback entry",
    );
    controller.abort(reason);
    assert.equal((await bounded(outcome, "in-flight abort")).error, reason);

    assert.equal(callbackExited, false);
    release.resolve();
    await bounded(callbackReturned.promise, "extractor callback exit");

    const independent = new AbortController();
    const result = await bounded(xberg.extract(input, config, independent.signal), "independent extraction");
    assert.equal(calls, 2);
    assert.deepEqual(
      result.results.map(({ content }) => content),
      ["callback result"],
    );
  } finally {
    controller.abort(reason);
    release.resolve();
    xberg.unregisterDocumentExtractor(name);
  }
});
