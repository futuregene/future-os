"""Create a local review copy of a PDF or slide deck produced by this worker.

Run with Python 3 in the worker's sandbox, NOT as an automatic preview handler.
The only output understood by Council is a receipt for immutable static pages.
No application server, uploads, editable-document parser in the UI or installer.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

MAX_SOURCE = 128 * 1024 * 1024
MAX_REVIEW = 8 * 1024 * 1024
MAX_PAGES = 100


def digest(data):
    return hashlib.sha256(data).hexdigest()


def immutable(path, data):
    # Never replace or truncate existing copies, including on interrupted runs.
    try:
        fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_EXCL, 0o600)
    except FileExistsError:
        if path.is_symlink() or not path.is_file() or path.stat().st_size != len(data) or path.read_bytes() != data:
            raise ValueError('existing snapshot is not the requested version')
        return
    with os.fdopen(fd, 'wb') as handle:
        handle.write(data)


def convert(src, tmp, run):
    # Separate profile: never attach to the user's running Office instance.
    office = shutil.which('soffice') or shutil.which('libreoffice')
    if not office:
        for p in ['/Applications/LibreOffice.app/Contents/MacOS/soffice',
                  str(Path(os.environ.get('ProgramFiles', 'C:/Program Files')) / 'LibreOffice/program/soffice.com')]:
            if Path(p).is_file():
                office = p
                break
    if not office:
        raise ValueError('PowerPoint page previews require LibreOffice')
    user = tmp / 'profile' / 'user'
    user.mkdir(parents=True)
    # Headless macOS builds can see only bundled Latin fonts. Without a CJK
    # fallback the extracted text is correct but the slide itself is blank.
    if sys.platform == 'darwin':
        font = Path('/System/Library/Fonts/Supplemental/Arial Unicode.ttf')
        if font.is_file():
            (user / 'fonts').mkdir()
            (user / 'fonts' / font.name).symlink_to(font)
    (user / 'registrymodifications.xcu').write_text(
        '<oor:items xmlns:oor="http://openoffice.org/2001/registry">'
        '<item oor:path="/org.openoffice.Office.Common/Security/Scripting">'
        '<prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>'
        '<prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>'
        '</item><item oor:path="/org.openoffice.Office.Common/Security/Net">'
        '<prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop></item>'
        '</oor:items>', encoding='utf8')
    run([office, '-env:UserInstallation=' + user.parent.as_uri(), '--headless', '--norestore',
         '--nodefault', '--nolockcheck', '--convert-to', 'pdf:impress_pdf_Export', '--outdir', str(tmp), str(src)])
    return src.with_suffix('.pdf')


def pages(pdf, run, tmp):
    if not pdf.is_file() or not 0 < pdf.stat().st_size <= MAX_SOURCE:
        raise ValueError('PDF conversion unsuccessful or too large')
    info = run(['pdfinfo', str(pdf)])
    count = re.search(rb'^Pages:\s+(\d+)', info, re.M)
    if not count or not 1 <= int(count[1]) <= MAX_PAGES:
        raise ValueError('expected 1 to 100 pages')
    result = []
    remaining = MAX_REVIEW
    for i in range(1, int(count[1]) + 1):
        page = ['-f', str(i), '-l', str(i)]
        run(['pdftoppm', *page, '-singlefile', '-scale-to', '1440', '-jpeg', '-jpegopt',
             'quality=82', str(pdf), str(tmp / 'page')])
        raster = tmp / 'page.jpg'
        if not 0 < raster.stat().st_size <= 1048576:
            raise ValueError('page exceeds preview limit')
        image = base64.b64encode(raster.read_bytes()).decode('ascii')
        raster.unlink()
        # A scanned slide can have no text; it is still a valid visual page.
        raw = run(['pdftotext', *page, '-enc', 'UTF-8', '-nopgbrk', str(pdf), '-'])
        text = ' '.join(raw[:4000].decode('utf8', errors='ignore').split())
        remaining -= len(image) + len(text.encode())
        if remaining < 0:
            raise ValueError('preview exceeds 8 MiB')
        result.append({'image': image, 'text': text})
    return result


def publish(source):
    cwd = Path.cwd().resolve()
    if source.is_symlink() or not source.is_file() or source.resolve().parent != cwd:
        raise ValueError('publish only a newly generated regular file at the workspace root')
    kind = source.suffix[1:].lower()
    if kind not in ('pdf', 'ppt', 'pptx') or len(source.name) > 120 or not re.fullmatch(r'[\w ()（）.-]+', source.name) or source.name.startswith('.'):
        raise ValueError('use a simple PDF, PPT or PPTX filename')
    if not 0 < source.stat().st_size <= MAX_SOURCE:
        raise ValueError('file exceeds 128 MiB')
    if not all(shutil.which(cmd) for cmd in ['pdfinfo', 'pdftoppm', 'pdftotext']):
        raise ValueError('page previews require Poppler (pdfinfo, pdftoppm, pdftotext)')
    data = source.read_bytes()
    identity = digest(data)
    deadline = time.monotonic() + 105
    with tempfile.TemporaryDirectory(prefix='futureos-review-') as folder:
        tmp = Path(folder).resolve()

        def run(args):
            timeout = deadline - time.monotonic()
            if timeout <= 0:
                raise ValueError('render deadline expired')
            return subprocess.run(args, check=True, cwd=tmp, env={**os.environ, 'LC_ALL': 'C'},
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, timeout=timeout).stdout

        copy = tmp / ('document.' + kind)
        copy.write_bytes(data)
        pdf = copy if kind == 'pdf' else convert(copy, tmp, run)
        doc = {'name': source.name, 'format': kind, 'sourceDigest': identity, 'pages': pages(pdf, run, tmp)}
        snapshot = json.dumps(doc, ensure_ascii=False, separators=(',', ':')).encode('utf8')
    if len(snapshot) > MAX_REVIEW:
        raise ValueError('preview exceeds 8 MiB')
    root = digest(snapshot)
    immutable(cwd / ('.futureos-source-' + identity + '.' + kind), data)
    immutable(cwd / ('.futureos-review-' + root + '.json'), snapshot)
    receipt = {'name': source.name, 'format': kind, 'sourceDigest': identity, 'digest': root, 'pages': len(doc['pages'])}
    print('```futureos-document')
    print(json.dumps(receipt, ensure_ascii=False, separators=(',', ':')))
    print('```')


if __name__ == '__main__':
    try:
        if len(sys.argv) != 2:
            raise ValueError('usage: python3 -I council_publish.py OUTPUT.pdf')
        publish(Path(sys.argv[1]))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit('No review published: ' + str(error))
