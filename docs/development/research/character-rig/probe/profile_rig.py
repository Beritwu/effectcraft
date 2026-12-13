from image2live2d import samples
from image2live2d.pipeline import rig_from_stack
from image2live2d.core.decompose import from_layer_dir
from time import perf_counter as now
from pathlib import Path
from tempfile import TemporaryDirectory
from statistics import median
import sys, json, cProfile, pstats
def run(f,sz):
 with TemporaryDirectory() as td:
  f(td, size=sz)
  t=now()
  stack=from_layer_dir(td)
  n=len(stack.layers)
  r=rig_from_stack(stack,name="sample")
  end=now()
  s=r.model_dump_json()
  return [round((end-t)*1000,1),round((now()-end)*1000,1),n,len(r.parts),len(s),sum(len(m.vertices) for m in r.meshes)]
for f in (samples.make_sample_layers,samples.make_sample_fullbody):
 a=[run(f,512) for _ in range(5)]
 print(f.__name__,a,flush=True)
print("1024",run(samples.make_sample_fullbody,1024),flush=True)
p=cProfile.Profile();p.runcall(run,samples.make_sample_fullbody,512);pstats.Stats(p).strip_dirs().sort_stats('tottime').print_stats(18)
