"""Full-bleed Webbing artwork adapted from the original desktop Workshop renderer.

The original rendered a rounded face + edge lighting, then inset it in an ICNS.
For iOS, retain the material, strap, stitches, mark and seeded texture, but let
SpringBoard supply the outer corners. Run this only to rebuild the master PNGs:
    python3 -m pip install -r ios/IconArtwork/requirements-webbing.txt
    python3 ios/IconArtwork/render_webbing.py
"""
from pathlib import Path
import numpy as np
from numpy import exp, cos, sin, pi, abs, clip, maximum as mx, minimum as mn
from scipy.ndimage import map_coordinates
from PIL import Image

def sm(t):
    t=clip(t,0,1); return t*t*(3-2*t)

def g(t):return exp(-t*t)

def rgba(c):
    if isinstance(c,str):return np.array([int(c[i:i+2],16) for i in [0,2,4]],np.float32)
    return np.asarray(c,np.float32)

def at(x):return np.asarray(x,np.float32)[...,None]

def mix(a,b,f):return rgba(a)+(rgba(b)-rgba(a))*at(f)

def add(c,t,v='ffffff'):return c+rgba(v)*at(t)

def glow(x,y,x0,y0,rx,ry):return g((x-x0)/rx)*g((y-y0)/ry)

def box(x,y,a,b,r,p=2):
    u=abs(x)-(a-r);v=abs(y)-(b-r)
    return (mx(0,u)**p+mx(0,v)**p)**(1/p)+mn(0,mx(u,v))-r

def mark(x,y):
    s=40
    u=x+186;v=abs(y)
    h=1e5
    for i in range(5):
        h=mn(h,box(u-(4-i)*s,v-i*s,61.5,22.7,2.1))
    return h,box(x-174,y-140,100,40,2.5)

def grad(t,*stops):
    a,b=zip(*stops); b=np.stack([rgba(v) for v in b]);return np.stack([np.interp(t,a,v).astype('f') for v in b.T],axis=-1)

def noise(x,y,w,h,seed):
    z=np.random.default_rng(seed).standard_normal((168,111)).astype('f');return map_coordinates(z,np.broadcast_arrays(y/h+74.1,x/w+39.7),order=1,mode='grid-wrap')

def harness(x,y,plain=False):
    s=y+x*.21
    c=grad(s,(-661,'fafafa'),(-201,'e7e6e2'),(230,'c4c5c6'),(604,'aaabad'))
    c=add(c,.006*cos(y*2.9)+.005*sin(y*1.38))
    u=abs(x);v=abs(y)
    d=box(x,v-322,224,43,38)
    c=add(c,.23*g((d-5)/4.3)*sm((y+324)/716)-.134*g(d/4))
    c=mix(c,'5b5956',sm((1-d)/4));c=mix(c,'090909',sm((-d-4)/8))
    c=mix(c,'140902',.71*sm((55-box(x-15,y-11,187,315,41))/113))
    c=mix(c,'180d08',.64*sm((14-box(x-8,y,187,315,18))/36))
    # webbing
    d=box(x,y,189,353,17)
    f=grad(y,(-337,'340d04'),(-315,'b93709'),(-263,'ff6622'),(-170,'ff5312'),(157,'f54104'),(251,'f74406'),(292,'ba2c00'),(340,'370d04'))
    f=add(f,.17*g((y+275)/25)+.084*g((y-238)/28),'ffecbd')
    f=add(f,.22*g((x+180)/7)-.164*g((u-166)/4)-.25*g((u-189)/5),'ffca8e')
    h,k=mark((x+3)*1.94,y*1.94)
    stitch=box(u-163,(y+8)%16-8,2.1,5.63,2.1)
    f=add(f,-.146*g((u-164)/4.2)-.127*g((u-152)/2.6),'fda37a')
    f=add(f,.176*g((u-151)/1.62),'ffceaa')
    f=add(f,.43*sm(.5-stitch)*sm((300-v)/79),'ffbd8b')
    f=add(f,.089*g((u-181)/2.2)*(.54+sin(y*1.95)*.5),'ffc591')
    f=add(f,-.17*g((v-346)/18),'ff5e16')
    f=add(f,.105*g((y-251)/31),'feaa65')
    f=add(f,-.105*g((v-332)/19),'ff720d')
    if not plain:
        f=mix(f,'fffbee',sm(.5-mn(h,k)/1.4))
    weave=cos(2*pi*y/5.6)*.051+sin(2*pi*x/7+cos(y*.67))*.043+cos((y*.5+x)*2.09)*.04
    f=add(f,(weave+.035*noise(x,y,1.3,1.1,18)),'eec8a5')
    return mix(c,f,sm(.5-d))


def render(plain=False):
    n = 1536  # Same supersampling/texture scale as the desktop masters.
    t = (np.arange(n, dtype='f') + .5) * (1024 / n) - 512
    x, y = t[None, :], t[:, None]
    c = harness(x, y, plain)
    c = add(c, np.random.default_rng(954).normal(0, 1, (n, n)) * .0084 * (n / 1024) ** .77)
    return Image.fromarray(clip(c + .5, 0, 255).astype('uint8')).resize(
        (1024, 1024), Image.Resampling.LANCZOS)


if __name__ == '__main__':
    for name in ('Webbing', 'WebbingPlain'):
        render(plain=name == 'WebbingPlain').save(Path(__file__).parent / 'masters' / (name + '.png'))
