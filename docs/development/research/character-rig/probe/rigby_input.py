import base64,json,tempfile
from image2live2d.samples import make_sample_fullbody
from image2live2d.core.decompose.sources import role_from_layer_name
from PIL import Image
from pathlib import Path
with tempfile.TemporaryDirectory() as temp:
    make_sample_fullbody(temp)
    items=[]
    for file in sorted(Path(temp).glob('*.png')):
        with Image.open(file) as im:
            a=im.getchannel('A')
            x,y,r,b=a.getbbox()
            items.append([file.stem.split('_',1)[1],(x+r)/2-256,512-(y+b)/2,r-x,b-y,base64.b64encode(a.crop((x,y,r,b)).tobytes()).decode()])
    Path('rigby-input.json').write_text(json.dumps(items))
print({x:role_from_layer_name(x).value for x in ['右眼','左眉毛','前发','后发','嘴巴','脸','上身','裙子','右手','左腿','eye_r','mouth']})
