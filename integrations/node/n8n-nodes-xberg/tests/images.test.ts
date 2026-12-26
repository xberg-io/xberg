// Run with: node --test tests/
import assert from "node:assert/strict";
import { test } from "node:test";

import { imageAttachments } from "../nodes/Xberg/images.ts";

test("each image with data becomes a numbered binary attachment", () => {
  const data = new Uint8Array([1, 2, 3]);

  const attachments = imageAttachments(
    [{ data, format: "JPEG", pageNumber: 2, width: 4, height: 5 }, { format: "png" }, { data, format: "jbig2" }],
    "report.pdf",
  );

  assert.deepEqual(
    attachments.map(({ property, fileName, mimeType }) => [property, fileName, mimeType]),
    [
      ["image_0", "report_image_0.jpg", "image/jpeg"],
      ["image_1", "report_image_1.bin", "application/octet-stream"],
    ],
  );
  assert.equal(attachments[0].data, data);
  assert.equal(attachments[0].json.pageNumber, 2);
  assert.equal(attachments[0].json.binaryProperty, "image_0");
});
