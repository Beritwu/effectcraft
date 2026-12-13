"""Run from a fresh, trusted copy. Only the files in sources.json are downloaded."""
from pathlib import Path
import hashlib, os, json, subprocess, sys, shutil, tempfile, time, urllib.request
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import urlparse

ROOT=Path(__file__).resolve().parent
CACHE=ROOT/'upstream'
FILES=json.loads((ROOT/'sources.json').read_text('utf-8'))
if not __debug__:
    raise RuntimeError('Run with assertions enabled')
if not shutil.which('node'):
    raise RuntimeError('Node.js is required')
def fetch(item):
    rel,m=item
    path=(CACHE/rel).resolve()
    if not path.is_relative_to(CACHE.resolve()) or urlparse(m['url']).netloc!='raw.githubusercontent.com':
        raise ValueError(rel)
    if path.is_file():
        data=path.read_bytes()
    else:
        if '--offline' in sys.argv:
            raise FileNotFoundError(rel)
        for attempt in range(3):
            try:
                with urllib.request.urlopen(m['url'],timeout=45) as stream:
                    data=stream.read(m['bytes']+1)
                break
            except OSError:
                if attempt==2: raise
                time.sleep(1+attempt)
    digest=hashlib.sha256(data).hexdigest()
    if digest!=m['sha256']:
        raise ValueError('SHA256 mismatch for '+rel)
    if not path.exists():
        path.parent.mkdir(exist_ok=True,parents=True)
        path.write_bytes(data)
print('Checking pinned sources. First online run downloads missing files from raw.githubusercontent.com.',flush=True)
with ThreadPoolExecutor(max_workers=5) as pool:
    list(pool.map(fetch,FILES.items()))
out=Path(tempfile.mkdtemp(prefix='result-',dir=ROOT))
print('Output:',out,flush=True)
env=dict(os.environ,PYTHONPATH=str(CACHE),PYTHONHASHSEED='0',OPENBLAS_NUM_THREADS='1',PYTHONDONTWRITEBYTECODE='1')
env.pop('PYTHONOPTIMIZE',None)
def run(*argv):
    subprocess.run(argv,cwd=out,env=env,check=True)
def py(name,*args):
    run(sys.executable,ROOT/name,*args)
def js(name,*args):
    run('node',ROOT/name,*args)
py('sample.py')
py('bridge.py')
py('psd_trial.py',CACHE/'iki.psd')
js('psd_trial.mjs',CACHE/'run.wasm')
js('check.mjs',CACHE/'run.wasm')
js('quality.mjs',CACHE/'run.wasm')
py('rigby_input.py')
run('node','--test',CACHE/'rigby/test/autorig.test.js')
js('compare.mjs',CACHE/'rigby')
if '--full' in sys.argv:
    py('speed.py')
print('Completed. Inspect check.json, quality.json, rigby.json, psd.json and optional speed.json in',out)
