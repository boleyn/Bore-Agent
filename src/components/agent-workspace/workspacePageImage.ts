// The page API counts 500,000 UTF-16 code units, including Markdown syntax.
const pageLimit = 500_000;
const imageType = /^image\/(jpeg|png|webp)$/;
const inlineImage = /^data:image\/(?:jpeg|png|webp);base64,([A-Za-z0-9+/]+={0,2})$/;

export function safePageImage(src: unknown): boolean {
  if (typeof src !== "string" || src.length > pageLimit) return false;
  const data = inlineImage.exec(src);
  if (data) return data[1].length % 4 === 0;
  if (src.length > 8192 || !/^https?:\/\/[^/?#]/i.test(src) || /[\s\\]/.test(src)) return false;
  try {
    const url = new URL(src);
    return !url.username && !url.password && !src.split(/[/?#]/)[2].includes("@");
  } catch {
    return false;
  }
}

function dataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error("无法读取图片，请重新选择。"));
    reader.readAsDataURL(blob);
  });
}

export async function pageImage(file: File, remaining: number): Promise<string> {
  if (!imageType.test(file.type)) throw new Error("请选择 JPG、PNG 或 WebP 图片。");
  if (file.size > 20 * 1024 * 1024) throw new Error("图片超过 20 MB，请先压缩再插入。");
  const budget = Math.min(pageLimit, remaining) - 100;
  const full = "页面剩余空间不足，请缩小图片或删减部分内容。";
  if (!Number.isFinite(budget) || budget < 26) throw new Error(full);

  const bitmap = await createImageBitmap(file).catch(() => {
    throw new Error("无法识别图片，请检查文件是否损坏。");
  });
  const canvas = document.createElement("canvas");
  try {
    const fits = (blob: Blob) => 13 + blob.type.length + 4 * Math.ceil(blob.size / 3) <= budget;
    if (fits(file)) return await dataUrl(file);
    const context = canvas.getContext("2d");
    if (!context) throw new Error("当前浏览器无法压缩图片，请换用较小的图片。");
    let scale = Math.min(1, 2048 / Math.max(bitmap.width, bitmap.height));
    for (let step = 0; step < 7; step++, scale *= 0.75) {
      canvas.width = Math.max(1, Math.round(bitmap.width * scale));
      canvas.height = Math.max(1, Math.round(bitmap.height * scale));
      context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      const result = await new Promise<Blob | null>(resolve =>
        canvas.toBlob(resolve, "image/webp", 0.88 - step * 0.05));
      if (!result) throw new Error("图片压缩失败，请换用较小的图片。");
      if (fits(result)) return await dataUrl(result);
    }
    throw new Error(full);
  } finally {
    bitmap.close();
    canvas.width = canvas.height = 0;
  }
}
