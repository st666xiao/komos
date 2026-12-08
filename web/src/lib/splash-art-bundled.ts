import type { ArtItem } from './art-stage'
import art01 from '../assets/splash-art/art-01.webp'
import art02 from '../assets/splash-art/art-02.webp'
import art03 from '../assets/splash-art/art-03.webp'
import art04 from '../assets/splash-art/art-04.webp'
import art05 from '../assets/splash-art/art-05.webp'
import art06 from '../assets/splash-art/art-06.webp'
import art07 from '../assets/splash-art/art-07.webp'

/**
 * 内置 7 张冷启动与无缓存兜底插画（随懒加载 chunk 打包，绝不打进首屏）。
 * 全部由 `web/scripts/gen-splash-art.py` 程序绘制（墨纸抽象构图），不含第三方作品。
 */
export const BUNDLED_SPLASH_ART: readonly ArtItem[] = [
  {
    key: 'bundled:art-01.webp',
    src: art01,
    w: 1066,
    h: 1600,
    color: '#e4ddcf',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-02.webp',
    src: art02,
    w: 1066,
    h: 1600,
    color: '#c9c4b8',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-03.webp',
    src: art03,
    w: 1066,
    h: 1600,
    color: '#867d71',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-04.webp',
    src: art04,
    w: 1066,
    h: 1600,
    color: '#888379',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-05.webp',
    src: art05,
    w: 1066,
    h: 1600,
    color: '#8c7d73',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-06.webp',
    src: art06,
    w: 1066,
    h: 1600,
    color: '#211c18',
    motion: { type: 'kenburns' },
  },
  {
    key: 'bundled:art-07.webp',
    src: art07,
    w: 1066,
    h: 1600,
    color: '#eae2d5',
    motion: { type: 'kenburns' },
  },
]
