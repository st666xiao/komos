#version 300 es
precision highp float;
in vec2 uv;out vec4 o;
uniform float aspect,time,hor,lamp,moonLit,stars,front,snow,moonW,trainX,trainOn,unit;
uniform vec2 sun,moon,look;
uniform vec3 zen,mid,low,sunc,lit,shade;
uniform vec4 plat;   // 左下角 x,y 宽 高
uniform vec4 car;    // 0,y 宽 高
uniform vec2 lampAt;
uniform vec4 rings[5];
uniform sampler2D skyT,platA,platE,carA,carE;
//NOISE
vec3 sky(vec2 p){return texture(skyT,vec2(clamp(p.x/aspect+.5,.001,.999),clamp((p.y-hor+.004)/(1.-hor+.004),.001,.999))).rgb;}
vec2 at(vec2 p,vec4 b){return (p-b.xy)/b.zw;}
float inside(vec2 u){return step(0.,u.x)*step(u.x,1.)*step(0.,u.y)*step(u.y,1.);}
vec3 amb(){return mix(mix(mid,low,.35),zen,.3)*.95+vec3(.02,.025,.04);}
// 物件受光：天光铺底，太阳给边，灯给暖
vec4 thing(sampler2D A,sampler2D E,vec2 u,vec2 p,vec2 size,float warm){
 if(inside(u)<.5)return vec4(0);
 vec4 a=texture(A,u);if(a.a<.003)return vec4(0);
 vec3 al=a.rgb/a.a;al*=al;
 vec2 src=mix(sun,moon,moonW);vec3 sc=mix(sunc*smoothstep(hor-.2,hor,sun.y),vec3(.42,.52,.8)*moonLit*.6,moonW);
 vec2 L=normalize(src-p+vec2(0,.12));
 float r=texture(A,u+L*.0026/size).a,r2=texture(A,u+L*.006/size).a;
 float rim=clamp(a.a-r,0.,1.)*.9+clamp(a.a-r2,0.,1.)*.5;
 float day=smoothstep(hor-.02,hor+.35,sun.y);
 vec3 c=al*(amb()*(.62+.5*day)+sunc*day*front*.85);
 c+=rim*sc*(.80-.45*day)*(al*.7+.3);
 vec3 lc=vec3(1.,.66,.32);
 float ld=length((p-lampAt)*vec2(1.,.9));
 c+=al*lc*warm*lamp*(.0042/(ld*ld+.0028));
 vec3 em=texture(E,u).rgb;c=mix(c,c*.3+em*1.12,clamp(max(em.r,max(em.g,em.b))*lamp*1.25,0.,1.));
 return vec4(c,a.a);
}
float line(float d,float w,float px){return smoothstep(w+px,w-px*.2,abs(d));}
// 电线杆、电线和水面上的铁轨
float track(vec2 p,float px){
 float by=car.y,g=.36,x=p.x+look.x*.006,id=floor(x/g+.5),fx=x-id*g,y=p.y-by;
 float a=line(fx,.0014,px)*step(-.012,y)*step(y,.150);
 a=max(a,line(y-.142,.0011,px)*step(abs(fx),.0135));a=max(a,line(y-.130,.0010,px)*step(abs(fx),.0105));
 float s=(fx/g+(fx<0.?1.:0.));float sag=4.*s*(1.-s);
 a=max(a,line(y-.1445+sag*.0145,.00035,px)*.72);a=max(a,line(y-.1318+sag*.0165,.00032,px)*.66);a=max(a,line(y-.1385+sag*.018,.00028,px)*.5);
 return a;
}
vec4 train(vec2 p){if(trainOn<.5)return vec4(0);vec2 u=vec2((p.x-trainX)/car.z,(p.y-car.y)/car.w);return thing(carA,carE,u,p,car.zw,0.);}
vec3 ink(){return mix(shade*.32,low*.22,.25)*(1.-.45*stars)+vec3(.006,.007,.012);}
float glow(vec2 p){float d=length((p-lampAt)*vec2(1.,1.05));return exp(-d*26.)*.75+exp(-d*8.)*.2;}
float trainGlow(vec2 p){if(trainOn<.5)return 0.;float x0=trainX+.03,x1=trainX+car.z-.03;float dx=max(max(x0-p.x,p.x-x1),0.);float dy=p.y-car.y-car.w*.55;return exp(-length(vec2(dx,dy*1.3))*24.);}
vec3 over(vec3 c,vec4 t){return mix(c,t.rgb,t.a);}
void main(){
 vec2 p=vec2((uv.x-.5)*aspect,uv.y);float px=1./unit;
 vec3 warm=vec3(1.,.62,.28);
 vec3 c;
 if(p.y>=hor){c=sky(p);}
 else{
  float d=hor-p.y,Z=1./(d+.018);vec2 w=vec2(p.x*Z*1.15,Z*2.2);
  vec2 n=vec2(fbm(w*vec2(1.,1.6)+vec2(time*.10,time*.16)),fbm(w*vec2(1.2,1.8)+vec2(31.-time*.08,time*.13)))-.48;
  vec2 f=vec2(vn(w*vec2(4.,7.)+time*.55),vn(w*vec2(4.6,8.)-time*.5))-.5;
  float amp=smoothstep(0.,.42,d);
  vec2 off=n*vec2(.030,.10)*amp+f*vec2(.006,.016)*amp;
  // 点一下的涟漪
  float rl=0.;for(int i=0;i<5;i++){vec4 r=rings[i];if(r.w<=0.)continue;float age=time-r.z;if(age<0.||age>5.)continue;
   vec2 q=(p-r.xy)*vec2(1.,3.1);float l=length(q),fr=age*.075;float wv=sin((l-fr)*230.)*exp(-pow((l-fr)*26.,2.))*exp(-age*.95);off.y+=wv*.030*r.w;rl+=wv*r.w;}
  // 水面离得越近，倒影在竖直方向拉得越散
  vec3 a=vec3(0);for(int i=0;i<4;i++){float k=(float(i)-1.5)*amp*.012;a+=sky(vec2(p.x+off.x,hor+d*.98+off.y+k));}
  c=a*.25;
  float near=smoothstep(.04,.40,d);
  vec3 deep=mix(zen*.55,shade*.62,.4);
  c=mix(c,c*mix(vec3(.93,.96,1.),vec3(.66,.76,.86),near)+deep*.10*near,.95);
  c=mix(c,deep,near*.26);
  // 太阳、月亮在水上碎开的光
  bool up=moonW<.5;vec2 src=up?sun:moon;vec3 sc=up?sunc*smoothstep(hor-.10,hor-.01,sun.y):vec3(.70,.80,1.)*moonLit*stars*.8;
  float sp=vn(w*vec2(5.,11.)+vec2(time*.4,time*.9))*vn(w*vec2(9.,17.)-vec2(time*.7,0.));
  float path=exp(-pow(abs(p.x+off.x*2.-src.x)/(.020+d*.24),2.))*smoothstep(.95,.1,src.y-hor);
  c+=sc*path*(smoothstep(.34,.62,sp)*1.0+.10)*smoothstep(0.,.02,d)*(1.-near*.55);
  c+=(sc*.2+low*.12)*rl;
  // 物件的倒影：各自沿着自己的水线翻下去
  vec2 rp=vec2(p.x+off.x*.55,2.*car.y-p.y+off.y*.34);
  if(p.y<car.y){float fade=.80;c=mix(c,ink(),track(rp,px*2.2)*.62);vec4 t=train(rp);c=mix(c,t.rgb*.86,t.a*fade);c+=warm*trainGlow(vec2(rp.x,mix(rp.y,car.y+car.w*.55,.55)))*lamp*.30;}
  vec2 pr=vec2(p.x+off.x*.62,2.*plat.y-p.y+off.y*.42);
  if(p.y<plat.y+.004){vec4 t=thing(platA,platE,at(pr,plat),pr,plat.zw,1.);c=mix(c,t.rgb*.80,t.a*.86*smoothstep(.0,.004,plat.y+.004-p.y));}
  float lx=(p.x+off.x*1.6-lampAt.x);float ly=plat.y-p.y;
  c+=warm*lamp*exp(-pow(lx/(.012+max(ly,0.)*.10),2.))*smoothstep(-.01,.03,ly)*exp(-max(ly,0.)*5.)*(.28+.9*smoothstep(.25,.6,sp));
  c=mix(c,low+sunc*.06*exp(-abs(p.x-sun.x)*2.),exp(-d*120.)*.55);
 }
 // 铁轨、电车、站台
 float by=car.y;
 float rail=max(line(p.y-by-.0015,.0011,px),line(p.y-by+.0035,.0008,px)*.7);
 c=mix(c,ink(),rail*.8);
 c=mix(c,ink(),track(p,px)*step(by-.012,p.y));
 c=over(c,train(p));c+=warm*trainGlow(p)*lamp*.34;
 c=over(c,thing(platA,platE,at(p,plat),p,plat.zw,1.));
 c+=warm*glow(p)*lamp;
 // 海鸥
 float day=smoothstep(hor+.02,hor+.2,sun.y);
 for(int i=0;i<4;i++){float k=float(i);vec2 b=vec2(mod(time*.011+k*.137+.2,1.6*aspect)-.8*aspect,hor+.20+.05*sin(k*2.7)+.012*sin(time*.4+k));vec2 q=(p-b)/(.0085+.002*sin(k*5.));float fl=.35+.45*sin(time*(3.+k*.4)+k*2.);
  float w=abs(q.x);float yv=q.y-(w*fl-w*w*.55*(.6+fl));c=mix(c,mix(shade*.6,vec3(1),.55*front),smoothstep(.17,.05,abs(yv)*(1.+w))*step(w,1.)*day*.8);}
 // 雪
 if(snow>.01)for(int i=0;i<4;i++){float k=float(i),s=mix(26.,7.,k/3.);vec2 q=p*s+vec2(time*(.22+.1*k)+sin(time*.3+p.y*3.+k)*.35,time*(.55+.22*k));vec2 id=floor(q),r=h22(id+k*37.);if(r.x>.42)continue;
  vec2 f=fract(q)-.5-(r.yx-.5)*.6;float rad=mix(.05,.075,r.y);float a=smoothstep(rad,rad*.25,length(f));vec3 sn=mix(low,vec3(1),.62)*mix(1.15,.62,stars)+warm*lamp*glow(p)*1.6;c=mix(c,max(c,sn),a*snow*mix(.5,.8,k/3.));}
 // 压暗四角，加一点纸的颗粒
 vec2 v=uv-.5;c*=1.-dot(v,v)*.34;
 c=1.-exp(-c*1.5);c=pow(max(c,0.),vec3(.70));c=mix(c,c*c*(3.-2.*c),.55);
 float gr=h21(floor(uv*vec2(aspect,1.)*unit*.8))-.5;c+=gr*.022;
 o=vec4(c,1);
}
