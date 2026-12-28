#version 300 es
precision highp float;
in vec2 uv;out vec4 o;
uniform float aspect,time,hor,stars,moonLit,frontal,moonW,big;
uniform vec2 sun,moon,drift;
uniform vec3 zen,mid,low,sunc,lit,shade;
uniform sampler2D c0,c1,c2;
//NOISE
vec3 air(vec2 p){
 float e=clamp((p.y-hor)/(1.-hor),0.,1.);
 vec3 c=mix(low,mid,smoothstep(0.,.42,e));c=mix(c,zen,smoothstep(.22,1.,e));
 float d=length((p-sun)*vec2(1.,1.25)),up=smoothstep(-.22,.02,sun.y-hor);
 c+=sunc*(exp(-d*7.)*.55+exp(-d*2.4)*.26)*up;
 return c;
}
vec3 nrm(vec4 t,float flip){vec2 n=t.xy/max(t.a,.01)*2.-1.;n.x*=flip;return normalize(vec3(n,sqrt(max(.02,1.-dot(n,n)))));}
float hgt(vec4 t){return t.z/max(t.a,.01);}
vec4 cloud(sampler2D t,vec2 p,vec2 org,vec2 world,float flip,float haze,float soft){
 vec2 u=(p-org)/world;if(u.y<0.||u.y>1.)return vec4(0);
 // 附近没有云就不往下算
 if(textureLod(t,vec2(u.x*flip,u.y),4.5).a<.004)return vec4(0);
 vec2 wob=vec2(fbm(p*22.+time*.03),fbm(p*22.+9.-time*.025))-.48,wo2=vec2(vn(p*95.),vn(p*95.+5.))-.5;
 u+=(wob*.0085+wo2*.0022)/world*soft;u.x*=flip;
 vec4 c=textureLod(t,u,1.),m=textureLod(t,u,3.6),b=textureLod(t,u,5.),bb=textureLod(t,u,6.6);
 // 边缘：一半清楚，一半化开
 float wisp=fbm(p*34.+3.);float a=smoothstep(.12,.72,mix(c.a,m.a,.35)+(wisp-.5)*.55*(1.-m.a));if(a<.004)return vec4(0);
 vec2 src=mix(sun,moon,moonW);
 vec2 to=src-p;float far=length(to);vec3 L=normalize(vec3(to/max(far,.25),frontal));
 float h=hgt(c),hm=hgt(m),hb=hgt(b),hh=hgt(bb);
 // 先看大块明暗，再看团，最后才是细部
 float d1=dot(nrm(c,flip),L),d2=dot(nrm(m,flip),L),d3=dot(nrm(b,flip),L);
 float d=d1*.15+d2*.31+d3*.54;
 vec2 st=normalize(to)*.015/world*vec2(flip,1.);float occ=0.;
 for(int i=1;i<=9;i++){float k=float(i);vec4 q=textureLod(t,u+st*k,2.+k*.3);float g=hgt(q)*step(.3,q.a);occ=max(occ,(g-hm)-k*.010*(.3+frontal));}
 float sh=exp(-occ*8.);
 float tall=clamp((p.y-org.y-.03*big)/(world.y*.62),0.,1.);
 float v=smoothstep(-.32,.80,d)*mix(.36,1.,sh);
 v+=clamp((hm-hh)*1.5,-.16,.16)+clamp((h-hm)*1.6,-.12,.10);
 v*=mix(.52,1.12,smoothstep(0.,.75,tall));
 v+=smoothstep(.62,.95,d1)*smoothstep(.45,.8,v)*.16;v=clamp(v,0.,1.);
 float g=v*5.+(fbm(p*60.)-.5)*.9;v=mix(v,(floor(g)+smoothstep(.2,.8,fract(g)))/5.,.38);
 vec3 half_=mix(shade,lit,.50)+sunc*.06;
 vec3 col=v<.5?mix(shade,half_,v*2.):mix(half_,lit,(v-.5)*2.);
 float edge=1.-smoothstep(.2,1.,bb.a),thin=1.-smoothstep(.45,1.,m.a);
 float ds=length(sun-p),dm=length(moon-p);
 col+=(thin*.60+edge*.30)*(sunc*exp(-ds*2.6)*smoothstep(hor-.2,hor-.02,sun.y)+vec3(.62,.74,1.)*moonLit*.8*exp(-dm*2.6)*moonW*stars);
 // 云脚化在天边的雾里
 float mist=clamp(haze*.18+haze*exp(-(p.y-hor)*5.5)*1.5,0.,.96);
 col=mix(col,air(p),mist);
 return vec4(col,a*smoothstep(0.,.05,p.y-hor+.012));
}
float ridge(float x,float s){return fbm(vec2(x*2.2+s,s))*.7+fbm(vec2(x*7.+s,s*2.))*.3;}
void main(){
 vec2 p=vec2((uv.x-.5)*aspect,mix(hor-.004,1.,uv.y));
 vec3 c=air(p);
 float e=(p.y-hor)/(1.-hor);
 // 星和银河
 if(stars>.01){
  vec2 mw=mat2(.82,.57,-.57,.82)*(p-vec2(.1,.75));
  float band=exp(-mw.y*mw.y*26.),dust=fbm(mw*vec2(3.2,7.)+4.),dd=fbm(mw*vec2(9.,16.)+1.);
  float m=band*smoothstep(.28,.8,dust)*(.55+.7*dd);
  c+=stars*m*mix(vec3(.16,.2,.42),vec3(.46,.36,.5),dust)*.95*smoothstep(0.,.3,e);
  for(int i=0;i<3;i++){float k=70.+float(i)*85.;vec2 g=p*k+float(i)*17.,id=floor(g);vec2 r=h22(id);
   float bright=pow(h21(id+3.),mix(26.,7.,band*.6)-float(i)*2.);
   vec2 f=fract(g)-.5-(r-.5)*.7;float tw=.7+.3*sin(time*(1.+r.x*3.)+r.y*40.);
   c+=stars*bright*tw*smoothstep(.13+.12*bright,.0,length(f))*mix(vec3(.75,.85,1.),vec3(1.,.88,.72),r.x)*smoothstep(.02,.28,e)*1.5;}
 }
 // 高空的薄云
 vec2 cq=vec2(p.x*1.1+drift.x*.6,(p.y-hor)*5.2);cq+=fbm(cq*1.4)*.7;
 float ci=smoothstep(.47,.86,fbm(cq*vec2(1.25,1.9)+2.))*smoothstep(.12,.5,e)*(1.-smoothstep(.8,1.15,e)*.5);
 vec3 cic=mix(mix(mid,lit,.75),lit+sunc*.22,exp(-length(p-sun)*1.7));
 c=mix(c,cic,ci*.5*(1.-stars*.75));
 // 太阳和月亮
 float sd=length(p-sun),sr=.043;
 c=mix(c,sunc*mix(1.25,3.2,smoothstep(hor+.02,hor+.16,sun.y))+mix(vec3(.10,.05,.02),vec3(.55,.42,.22),smoothstep(hor+.02,hor+.16,sun.y)),smoothstep(sr+.0016,sr-.0012,sd));
 if(moonLit>.01){vec2 mp=(p-moon)/.034;float md=length(mp);
  float ph=moonLit;c+=vec3(.55,.68,.95)*(exp(-md*.62)*.42+exp(-md*.16)*.12)*stars;
  if(md<1.03){float z=sqrt(max(0.,1.-md*md));float cosp=1.-2.*ph;float term=smoothstep(-.06,.10,mp.x*sqrt(max(0.,1.-cosp*cosp))-z*cosp);
   float mar=fbm(mp*1.7+5.);vec3 mc=mix(vec3(.98,.97,.90),vec3(.72,.76,.82),smoothstep(.42,.66,mar)*.7);
   c=mix(c,mc,smoothstep(1.03,.97,md)*term*smoothstep(0.,.5,stars));}}
 vec4 k;
 k=cloud(c2,p,vec2(-drift.x*.35,hor-.02*big),vec2(2.6,.325)*big,1.,.62,.35);c=mix(c,k.rgb,k.a);
 k=cloud(c1,p,vec2(-drift.x*.6+.35*big,hor-.03*big),vec2(3.2,.8)*big,1.,.55,1.);c=mix(c,k.rgb,k.a);
 k=cloud(c0,p,vec2(drift.y-drift.x*.25,hor-.03*big),vec2(3.2,.8)*big,1.,.42,1.);c=mix(c,k.rgb,k.a);
 // 远处的岛
 float r1=hor+.008+max(0.,ridge(p.x+4.,2.)-.44)*.17,r2=hor+max(0.,ridge(p.x*1.3+9.,7.)-.5)*.15;
 vec3 isle=mix(shade,low,.55);
 c=mix(c,isle,smoothstep(.0012,-.0012,p.y-r1)*.85);
 c=mix(c,mix(shade*.72,low,.22),smoothstep(.0012,-.0012,p.y-r2)*.95);
 c=mix(c,low+sunc*.08*exp(-abs(p.x-sun.x)*2.),exp(-max(0.,p.y-hor)*95.)*.6);
 o=vec4(c,1);
}
