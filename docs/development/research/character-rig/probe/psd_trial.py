"""Only the pinned rectangular test file is supported by this adapter."""
import hashlib,json,sys,tempfile
from pathlib import Path
from PIL import Image
from bridge import encode
from image2live2d.core.decompose.sources import RawLayer,raws_to_stack
from image2live2d.pipeline import rig_from_stack
source=Path(sys.argv[1] if len(sys.argv)>1 else 'iki.psd')
assert hashlib.sha256(source.read_bytes()).hexdigest()=='252c5cf13f79f68de342df9bb7728889bc7f141ab8dcf7006bed7031dba7d2e5'
with Image.open(source) as psd:
    canvas=psd.size
    metadata=psd.layers
    raws=[]
    for i,(name,_,box,_) in enumerate(metadata,1):
        psd.seek(i)
        raws.append(RawLayer(name,psd.crop(box).convert('RGBA'),box[:2]))
with tempfile.TemporaryDirectory() as temp:
    stack=raws_to_stack(raws,canvas,temp)
    rig=rig_from_stack(stack,name='iki-fixture')
    data=encode(rig,temp,*canvas,guard=True,crop=True)
    Path('iki.p2lrt').write_bytes(data)
    print([x.name for x in raws],len(rig.parts),len(rig.parameters),len(rig.animations),len(data))
