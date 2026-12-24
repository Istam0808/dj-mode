// The picture picked for a podcast's cover, made into the JPEG that
// directories take. Drawn anew, so nothing the camera wrote into the file
// (the place, the time) goes along.
import { coverCrop } from "./podcastInfo";

export async function coverJpeg(file: Blob): Promise<{ jpeg: Uint8Array; small: boolean }> {
  const url = URL.createObjectURL(file);
  try {
    const img = new Image();
    img.src = url;
    await img.decode().catch(() => undefined);
    const crop = coverCrop(img.naturalWidth, img.naturalHeight);
    if (!crop) throw "Картинка не открывается — возьмите JPEG или PNG";
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = crop.size;
    const x = canvas.getContext("2d");
    if (!x) throw "Картинка не открывается";
    // (JPEG knows no transparency: it would turn black.)
    x.fillStyle = "#ffffff";
    x.fillRect(0, 0, crop.size, crop.size);
    x.imageSmoothingQuality = "high";
    x.drawImage(img, crop.x, crop.y, crop.side, crop.side, 0, 0, crop.size, crop.size);
    const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done, "image/jpeg", 0.88));
    if (!blob) throw "Обложка не получилась — возьмите другую картинку";
    return { jpeg: new Uint8Array(await blob.arrayBuffer()), small: crop.small };
  } finally {
    URL.revokeObjectURL(url);
  }
}
