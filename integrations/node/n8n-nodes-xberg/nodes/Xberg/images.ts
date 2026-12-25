// Fields of the binding's `ExtractedImage` the node reports. This module imports
// nothing, so it can be tested without the native addon or n8n. ~keep
export interface XbergImage {
  data?: Uint8Array;
  format?: string;
  pageNumber?: number;
  width?: number;
  height?: number;
  description?: string;
}

export interface ImageAttachment {
  property: string;
  fileName: string;
  mimeType: string;
  data: Uint8Array;
  json: {
    binaryProperty: string;
    format?: string;
    pageNumber?: number;
    width?: number;
    height?: number;
    description?: string;
  };
}

const IMAGE_TYPES: Record<string, [extension: string, mimeType: string]> = {
  bmp: ["bmp", "image/bmp"],
  gif: ["gif", "image/gif"],
  heif: ["heif", "image/heif"],
  jpeg: ["jpg", "image/jpeg"],
  jpg: ["jpg", "image/jpeg"],
  png: ["png", "image/png"],
  svg: ["svg", "image/svg+xml"],
  tiff: ["tiff", "image/tiff"],
  webp: ["webp", "image/webp"],
};

export function imageAttachments(images: XbergImage[], sourceFileName: string | undefined): ImageAttachment[] {
  const baseName = (sourceFileName ?? "document").replace(/\.[^.]+$/, "");
  const attachments: ImageAttachment[] = [];

  for (const image of images) {
    if (!image.data || image.data.length === 0) {
      continue;
    }
    const format = (image.format ?? "").toLowerCase();
    const [extension, mimeType] = IMAGE_TYPES[format] ?? ["bin", "application/octet-stream"];
    const property = `image_${attachments.length}`;
    attachments.push({
      property,
      fileName: `${baseName}_${property}.${extension}`,
      mimeType,
      data: image.data,
      json: {
        binaryProperty: property,
        format: image.format,
        pageNumber: image.pageNumber,
        width: image.width,
        height: image.height,
        description: image.description,
      },
    });
  }

  return attachments;
}
