from __future__ import annotations

import os
import sys
import tempfile
import uuid
from collections.abc import Callable
from functools import cache
from pathlib import Path
from typing import TYPE_CHECKING

import modal

if TYPE_CHECKING:
    import pymupdf as fitz
    from PIL import Image

MODEL_ID = "BDRC/tibetan-ocr"
MODEL_REVISION = "50506eb6d8ed8738df86b448f6f6cdc688de29ea"
MODEL_DIR = Path("/data/models/tibetan-ocr")
BATCH_SIZE = 32

image = modal.Image.debian_slim(python_version="3.12").apt_install("git").uv_pip_install(
    "huggingface-hub==1.31.0", "pillow==12.3.0", "pymupdf==1.28.2",
    "vllm==0.29.0",
    f"git+https://huggingface.co/{MODEL_ID}@{MODEL_REVISION}#subdirectory=vllm_paddleocr_seqpos",
)
app = modal.App("bdrc-tibetan-ocr")
volume = modal.Volume.from_name("bdrc-tibetan-ocr-data", create_if_missing=True)


def ensure_model() -> Path:
    from huggingface_hub import snapshot_download

    complete = MODEL_DIR / ".complete"
    if not complete.is_file() or complete.read_text().strip() != MODEL_REVISION:
        MODEL_DIR.mkdir(parents=True, exist_ok=True)
        snapshot_download(MODEL_ID, local_dir=MODEL_DIR, revision=MODEL_REVISION)
        complete.write_text(MODEL_REVISION)
        volume.commit()
    return MODEL_DIR


@cache
def load_recognizer() -> Callable[[list[Image.Image]], list[str]]:
    ensure_model()
    os.environ["OCR_VLLM_IMAGE_TOKEN_POSITIONS"] = "sequential"
    os.environ["VLLM_USE_FLASHINFER_SAMPLER"] = "0"
    sys.path.append(str(MODEL_DIR))
    from dry_logits_processor import (  # pyright: ignore[reportMissingImports]
        DRYLogitsProcessor,
    )
    from vllm import LLM, SamplingParams  # pyright: ignore[reportMissingImports]

    model = LLM(model=str(MODEL_DIR), logits_processors=[DRYLogitsProcessor])
    params = SamplingParams(
        temperature=0,
        max_tokens=4096,
        extra_args={
            "dry_multiplier": 0.8,
            "dry_base": 1.75,
            "dry_allowed_length": 12,
        },
    )
    messages = [{"role": "user", "content": [{"type": "image"}, {"type": "text", "text": "Extract all Tibetan text. Preserve line breaks."}]}]
    prompt = model.get_tokenizer().apply_chat_template(messages, add_generation_prompt=True, tokenize=False)

    def recognize(images: list[Image.Image]) -> list[str]:
        outputs = model.generate(
            [
                {"prompt": prompt, "multi_modal_data": {"image": image}}
                for image in images
            ],
            sampling_params=params,
        )
        return [output.outputs[0].text for output in outputs]

    return recognize


def page_block(page_number: int, text: str) -> str:
    return f"---Page {page_number}---\n{text.strip()}\n\n"


def render_page(page: fitz.Page) -> Image.Image:
    import pymupdf as fitz
    from PIL import Image

    pixmap = page.get_pixmap(dpi=200, colorspace=fitz.csRGB, alpha=False)
    return Image.frombytes("RGB", (pixmap.width, pixmap.height), pixmap.samples)


def convert_pdf(
    pdf_path: Path, recognize: Callable[[list[Image.Image]], list[str]]
) -> str:
    import pymupdf as fitz

    with fitz.open(pdf_path) as document:
        if document.needs_pass:
            raise ValueError("encrypted PDF is not supported")
        if len(document) == 0:
            raise ValueError("PDF has no pages")
        blocks = [""] * len(document)
        pages: list[tuple[int, Image.Image]] = []

        def flush_pages() -> None:
            for (number, _), text in zip(
                pages, recognize([image for _, image in pages]), strict=True
            ):
                blocks[number - 1] = page_block(number, text)
            pages.clear()

        for index in range(len(document)):
            number = index + 1
            print(f"Page {number}/{len(document)}")
            image = render_page(document[index])
            if image.getextrema() == ((255, 255),) * len(image.getbands()):
                blocks[index] = page_block(number, "")
            else:
                pages.append((number, image))
                if len(pages) == BATCH_SIZE:
                    flush_pages()
        if pages:
            flush_pages()
    return "".join(blocks)


@app.function(gpu="A10G", timeout=21600, volumes={"/data": volume}, image=image)
def ocr_pdf(job_path: str) -> str:
    os.environ.setdefault("HF_HOME", "/data/.hf")
    volume.reload()
    # load_recognizer is cached: the model loads only once a non-blank page needs it.
    return convert_pdf(Path("/data") / job_path, lambda pages: load_recognizer()(pages))


@app.local_entrypoint()
def main(pdf: str) -> None:
    source = Path(pdf).expanduser().resolve()
    if not source.is_file() or source.suffix.lower() != ".pdf":
        raise SystemExit(f"error: not a PDF file: {pdf}")
    destination = source.with_suffix(".txt")
    if destination.exists():
        print(f"warning: {destination} exists and will be overwritten", file=sys.stderr)
    job_path = f"jobs/{uuid.uuid4().hex}.pdf"
    temporary_path: Path | None = None
    try:
        with volume.batch_upload() as batch:
            batch.put_file(source, job_path)
        text = ocr_pdf.remote(job_path)
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=destination.parent, prefix=f".{destination.name}.", suffix=".tmp", delete=False) as temporary:
            temporary_path = Path(temporary.name)
            temporary.write(text)
        os.replace(temporary_path, destination)
        temporary_path = None
        print(f"Wrote {destination}")
    except KeyboardInterrupt:
        print("error: interrupted", file=sys.stderr)
        raise SystemExit(130) from None
    except Exception as error:  # noqa: BLE001
        print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1) from None
    finally:
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)
        try:
            volume.remove_file(job_path)
        except Exception:  # noqa: BLE001
            print(f"CORPUS_SEARCH_CLEANUP_PENDING {job_path}", flush=True)
