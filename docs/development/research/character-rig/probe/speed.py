"""Benchmark only, modifies isolated copies in a temporary directory."""
import os,sys,json,subprocess,tempfile,shutil,hashlib
from pathlib import Path
from statistics import median
from time import perf_counter
FAST = """
def summed_alpha_box(image, threshold):
    import numpy as np
    alpha = np.asarray(image.getchannel('A'))
    if alpha.max() < threshold:
        return None
    weighted = np.where(alpha >= max(threshold, 64), alpha, 0)
    if not weighted.any():
        weighted = alpha >= threshold
    def bounds(axis):
        mass = weighted.sum(axis=axis)
        hits = np.flatnonzero(mass >= 0.02 * mass.max())
        return int(hits[0]), int(hits[-1])
    left,right = bounds(0)
    top,bottom = bounds(1)
    return left,top,right,bottom
"""
def trial():
    from image2live2d.samples import make_sample_layers,make_sample_fullbody
    from image2live2d.core.decompose import from_layer_dir
    from image2live2d.pipeline import rig_from_stack
    result={}
    for name,fn,sz,n in [('face',make_sample_layers,512,5),('body',make_sample_fullbody,512,5),('body1024',make_sample_fullbody,1024,3)]:
        times=[]
        hashes=[]
        for _ in range(n):
            with tempfile.TemporaryDirectory() as tmp:
                fn(tmp,size=sz)
                start=perf_counter()
                rig=rig_from_stack(from_layer_dir(tmp), name=name)
                elapsed=perf_counter()-start
                times.append(round(elapsed*1000,2))
                digest=hashlib.sha256(rig.model_dump_json().encode())
                for texture in rig.textures:
                    digest.update((Path(tmp)/texture.path).read_bytes())
                hashes.append(digest.hexdigest())
        assert len(set(hashes)) == 1
        result[name]={'ms':times,'median_ms':median(times),'digest':hashes[0]}
    print(json.dumps(result))
def run():
    import image2live2d
    results=[]
    with tempfile.TemporaryDirectory() as temp:
        root=Path(temp)/'image2live2d'
        shutil.copytree(Path(image2live2d.__file__).parent,root,ignore=shutil.ignore_patterns('__pycache__'))
        runner=Path(temp)/'speed.py'
        shutil.copyfile(__file__,runner)
        for tag in ['base','optimized']:
            if tag=='optimized':
                import re
                for file,img,threshold in [('mesh/build','rgba','alpha_threshold'),('landmark/extract','rgba','alpha_threshold'),('synth/eye','img','DEFAULT_ALPHA_THRESHOLD'),('synth/blush','img','DEFAULT_ALPHA_THRESHOLD'),('synth/mouth','img','DEFAULT_ALPHA_THRESHOLD')]:
                    p=root/'core'/(file+'.py')
                    s,n=re.subn(r'box = alpha_bbox\(lambda [^\n]+','box = summed_alpha_box('+img+', '+threshold+')',p.read_text('utf-8'))
                    assert n==1
                    p.write_text(s+'\n'+FAST,encoding='utf-8')
            raw=subprocess.check_output([sys.executable,str(runner),'--trial'],cwd=temp,
                    env=dict(os.environ,PYTHONHASHSEED='0',OPENBLAS_NUM_THREADS='1'))
            data=json.loads(raw)
            results.append(data)
            print(tag,data,flush=True)
        for name,a in results[0].items():
            b=results[1][name]
            assert a['digest']==b['digest']
            print(name,round(a['median_ms']/b['median_ms'],2),'x  SHA256 match')
    Path('speed.json').write_text(json.dumps(results,indent=2))
if __name__=='__main__':
    trial() if '--trial' in sys.argv else run()
