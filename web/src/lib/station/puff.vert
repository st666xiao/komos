#version 300 es
in vec2 corner;in vec4 puff;in float seed;
uniform vec2 world;uniform float shift;
out vec2 q;flat out vec4 s;flat out float sd;
void main(){q=corner*1.45;s=puff;s.x+=shift*world.x;sd=seed;
 vec2 w=s.xy+q*s.z;gl_Position=vec4(w/world*2.-1.,0,1);}
