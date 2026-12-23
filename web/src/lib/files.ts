// Turns files from someone's computer into something a model can read.
import type { ChatFile } from './api.ts';

export const MAX_FILES = 10;
const MB = 1024 * 1024;
const MAX_TEXT = MB, MAX_PDF = 20 * MB;
/** Models shrink larger pictures anyway. */
const MAX_SIDE = 2048, MAX_PNG = 3 * MB;

export async function readFile(file: File): Promise<ChatFile> {
	const name = file.name || 'Pasted picture';
	// An SVG is text, and models read it as such.
	if (file.type.startsWith('image/') && file.type !== 'image/svg+xml') return { name, kind: 'image', data: await picture(file) };
	if (file.type === 'application/pdf' || /\.pdf$/i.test(name)) {
		if (file.size > MAX_PDF) throw new Error(`${name} is too large. A PDF can have up to ${MAX_PDF / MB} MB.`);
		return { name, kind: 'pdf', data: await dataUrl(new Blob([file], { type: 'application/pdf' })) };
	}
	if (file.size > MAX_TEXT) throw new Error(`${name} is too large. A text file can have up to ${MAX_TEXT / MB} MB.`);
	return { name, kind: 'text', data: decode(await file.arrayBuffer(), name) };
}

function decode(bytes: ArrayBuffer, name: string) {
	const [a, b] = new Uint8Array(bytes);
	const encoding = a === 0xff && b === 0xfe ? 'utf-16le' : a === 0xfe && b === 0xff ? 'utf-16be' : 'utf-8';
	let text = '\0';
	try {
		text = new TextDecoder(encoding, { fatal: true }).decode(bytes);
	} catch {
		// Not text, as handled below.
	}
	if (text.includes('\0')) throw new Error(`${name} cannot be read. Pictures, PDFs and text files work. Save other documents as a PDF first.`);
	if (!text.trim()) throw new Error(`${name} is empty.`);
	return text;
}

/** Drawn again, which turns it upright, drops hidden details such as where it was taken, and makes any format one that all models know. */
async function picture(file: File) {
	let image: ImageBitmap;
	try {
		image = await createImageBitmap(file);
	} catch {
		throw new Error(`${file.name || 'The picture'} cannot be opened by this browser. Save it as a JPEG or PNG first.`);
	}
	const scale = Math.min(1, MAX_SIDE / Math.max(image.width, image.height));
	const canvas = document.createElement('canvas');
	canvas.width = Math.max(1, Math.round(image.width * scale));
	canvas.height = Math.max(1, Math.round(image.height * scale));
	const draw = canvas.getContext('2d')!;
	const save = (type: string) => new Promise<Blob>((done, fail) => canvas.toBlob((b) => (b ? done(b) : fail(new Error(`${file.name} is too large.`))), type, 0.9));
	draw.drawImage(image, 0, 0, canvas.width, canvas.height);
	let out = file.type === 'image/jpeg' ? null : await save('image/png');
	if (!out || out.size > MAX_PNG) {
		// A JPEG has no transparency, and would turn it black.
		draw.globalCompositeOperation = 'destination-over';
		draw.fillStyle = '#fff';
		draw.fillRect(0, 0, canvas.width, canvas.height);
		out = await save('image/jpeg');
	}
	image.close();
	return dataUrl(out);
}

function dataUrl(blob: Blob): Promise<string> {
	return new Promise((done, fail) => {
		const reader = new FileReader();
		reader.onload = () => done(reader.result as string);
		reader.onerror = () => fail(new Error('The file could not be read.'));
		reader.readAsDataURL(blob);
	});
}
