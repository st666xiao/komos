#version 300 es
precision highp float;
in vec2 q;flat in vec4 s;flat in float sd;out vec4 o;
uniform vec2 world;uniform float base;
//NOISE
float bump(vec2 w){return fbm(w*24.+sd)*.66+fbm(w*88.+sd*3.)*.34;}
void main(){
 vec2 w=s.xy+q*s.z;vec2 k=vec2(mod(w.x+world.x,world.x),w.y);
 float n=bump(k),e=.0035;
 float r=length(q)*(1.+(n-.5)*.95);
 if(r>1.)discard;
 // 云底是平的，稍微毛一点
 if(k.y<base+(fbm(vec2(k.x*9.,3.))-.5)*.03)discard;
 float z=sqrt(1.-r*r),h=s.w+z*s.z+(n-.5)*s.z*.22;
 vec2 g=vec2(bump(k+vec2(e,0))-n,bump(k+vec2(0,e))-n)/e;
 vec3 N=normalize(vec3(q-g*.009,z+.12));
 o=vec4(N.xy*.5+.5,clamp(h*1.1+.35,0.,1.),1.);
 gl_FragDepth=clamp(.5-h*.8,0.,1.);
}
