"""Generate LiteShell page icons one at a time with Flux.2 klein base 4B (ComfyUI API).

python gen.py <out_dir> <name> [<name> ...]   (names from ICONS; 'all' = every one)
"""
import json
import sys
import time
import urllib.request

API = "http://127.0.0.1:8188"

STYLE = (
    "A single app icon, flat vector style, centered on a pure white background, "
    "a rounded square tile in dark charcoal grey (#202124) filling 90% of the image, "
    "on it one simple bold glyph in soft light blue (#8ab4f8) with small white (#e8eaed) accents, "
    "clean geometric shapes, thick even strokes, no text, no letters, no shadow, no gradient, "
    "minimal modern system settings icon, crisp edges, readable at 24 pixels. The glyph: "
)

ICONS = {
    "power": "a battery with a lightning bolt",
    "network": "two computer monitors connected by a network cable line",
    "programs": "an open box with a small square package rising out of it",
    "display": "a desktop monitor screen on a stand",
    "personalize": "a paint brush over a small palette",
    "update": "one thick circular arrow, a clean ring with a single arrowhead, like a refresh symbol",
    "controlpanel": "a gear cog with a small toggle switch beside it",
    "firewall": "a shield with a brick wall pattern",
    "printers": "a printer with a sheet of paper",
    "fonts": "a big bold capital letter A next to a small letter a, typography sample",
    "computer": "a desktop PC tower next to a small monitor",
    "keyboard": "a computer keyboard seen from above, rows of keys",
    "mouse": "a computer mouse seen from above",
    "headphones": "over-ear headphones",
    "gamepad": "a game controller gamepad",
    "phone": "a smartphone",
    "camera": "a webcam with a round lens",
    "storage": "a portable hard drive or USB flash drive",
    "device": "a generic electronic device, a small box with a plug cable",
    "clock": "a round analog wall clock face with two hands, next to a small globe",
    "users": "two separate person icons side by side, a big one and a smaller one behind it, each a round head above rounded shoulders, outlined",
    "defaultapps": "a grid of four small rounded app squares, one of them marked with a bold check mark",
    "security": "a shield with a bold check mark inside it",
    "sound": "a loudspeaker with three curved sound waves",
    "input": "one big computer mouse filling most of the tile, with one big keyboard key overlapping its lower right corner, bold simple shapes, few details",
    "recyclebin": "a trash can with a circular recycling arrow on its front",
    "widgets": "two big rounded rectangle cards side by side filling most of the tile, the left one tall with a big simple sun circle, the right one with two thick lines, bold simple shapes",
    "services": "one big speedometer gauge with a needle pointing right, with one small gear cog at its lower left corner, bold simple shapes, few details",
}


def post(path, data):
    req = urllib.request.Request(API + path, data=json.dumps(data).encode(), headers={"Content-Type": "application/json"})
    return json.load(urllib.request.urlopen(req, timeout=60))


def get(path):
    return json.load(urllib.request.urlopen(API + path, timeout=60))


def workflow(text, seed, size=512, steps=20):
    return {
        "70": {"class_type": "UNETLoader", "inputs": {"unet_name": "flux-2-klein-base-4b-fp8.safetensors", "weight_dtype": "default"}},
        "71": {"class_type": "CLIPLoader", "inputs": {"clip_name": "qwen_3_4b.safetensors", "type": "flux2", "device": "default"}},
        "72": {"class_type": "VAELoader", "inputs": {"vae_name": "flux2_klein_vae.safetensors"}},
        "74": {"class_type": "CLIPTextEncode", "inputs": {"text": text, "clip": ["71", 0]}},
        "67": {"class_type": "CLIPTextEncode", "inputs": {"text": "text, letters, watermark, photo, 3d render, gradient, blurry", "clip": ["71", 0]}},
        "63": {"class_type": "CFGGuider", "inputs": {"model": ["70", 0], "positive": ["74", 0], "negative": ["67", 0], "cfg": 5.0}},
        "61": {"class_type": "KSamplerSelect", "inputs": {"sampler_name": "euler"}},
        "62": {"class_type": "Flux2Scheduler", "inputs": {"steps": steps, "width": size, "height": size}},
        "66": {"class_type": "EmptyFlux2LatentImage", "inputs": {"width": size, "height": size, "batch_size": 1}},
        "73": {"class_type": "RandomNoise", "inputs": {"noise_seed": seed}},
        "64": {"class_type": "SamplerCustomAdvanced", "inputs": {"noise": ["73", 0], "guider": ["63", 0], "sampler": ["61", 0], "sigmas": ["62", 0], "latent_image": ["66", 0]}},
        "65": {"class_type": "VAEDecode", "inputs": {"samples": ["64", 0], "vae": ["72", 0]}},
        "9": {"class_type": "SaveImage", "inputs": {"filename_prefix": "liteshell_icon", "images": ["65", 0]}},
    }


def run(name, out_dir, seed):
    prompt = STYLE + ICONS[name]
    pid = post("/prompt", {"prompt": workflow(prompt, seed)})["prompt_id"]
    t0 = time.time()
    while True:
        time.sleep(2)
        h = get(f"/history/{pid}")
        if pid in h:
            entry = h[pid]
            status = entry.get("status", {})
            if status.get("status_str") == "error":
                raise SystemExit(f"{name}: error {json.dumps(status)[:800]}")
            imgs = entry["outputs"]["9"]["images"]
            img = imgs[0]
            q = f"/view?filename={img['filename']}&subfolder={img['subfolder']}&type={img['type']}"
            data = urllib.request.urlopen(API + q, timeout=60).read()
            path = f"{out_dir}/{name}.png"
            open(path, "wb").write(data)
            print(f"{name}: {time.time() - t0:.0f}s -> {path}", flush=True)
            return
        if time.time() - t0 > 900:
            raise SystemExit(f"{name}: timeout")


if __name__ == "__main__":
    out = sys.argv[1]
    names = sys.argv[2:]
    if names == ["all"]:
        names = list(ICONS)
    import os
    seed = int(os.environ.get("SEED", "20261105"))
    for n in names:
        run(n, out, seed)
