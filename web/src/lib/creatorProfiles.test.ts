import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  creatorInitial,
  formatCandidateReasons,
  formatCreatorLink,
  formatProfileAttribution,
} from './creatorProfiles.ts'
import type { CreatorProfile, ProfileCandidate } from '../api/creators.ts'

function baseProfile(overrides: Partial<CreatorProfile> = {}): CreatorProfile {
  return {
    kind: 'author',
    name: '水野みずの',
    hasProfile: false,
    bio: null,
    bioSource: null,
    bioSourceDetail: null,
    bioUpdatedAt: null,
    links: [],
    linksSource: null,
    linksSourceDetail: null,
    linksUpdatedAt: null,
    avatarUrl: null,
    avatarSource: null,
    avatarSourceDetail: null,
    avatarUpdatedAt: null,
    ehtagTag: null,
    ehtagBindSource: null,
    pixivUserId: null,
    pixivLastError: null,
    ...overrides,
  }
}

test('creatorInitial extracts first visible character with fallback', () => {
  assert.equal(creatorInitial('水野みずの'), '水')
  assert.equal(creatorInitial('  Hayato K.'), 'H')
  assert.equal(creatorInitial(''), '?')
  assert.equal(creatorInitial('   '), '?')
})

test('formatCreatorLink formats recognized sites, unknown domains, and rejects unsafe schemes', () => {
  assert.deepEqual(
    formatCreatorLink({ label: 'X', url: 'https://x.com/mizuno_mz' }),
    { site: 'X', handle: '@mizuno_mz', href: 'https://x.com/mizuno_mz' },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://www.pixiv.net/users/1234567' }),
    { site: 'Pixiv', handle: 'users/1234567', href: 'https://www.pixiv.net/users/1234567' },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://pixiv.me/kuroi_slug' }),
    { site: 'Pixiv', handle: 'kuroi_slug', href: 'https://pixiv.me/kuroi_slug' },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://mizuno.fanbox.cc' }),
    { site: 'Fanbox', handle: 'mizuno', href: 'https://mizuno.fanbox.cc/' },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://skeb.jp/@mizuno_mz' }),
    { site: 'Skeb', handle: '@mizuno_mz', href: 'https://skeb.jp/@mizuno_mz' },
  )
  assert.deepEqual(
    formatCreatorLink({
      label: '',
      url: 'https://www.dlsite.com/maniax/circle/profile/=/maker_id/RG012345.html',
    }),
    {
      site: 'DLsite',
      handle: 'RG012345',
      href: 'https://www.dlsite.com/maniax/circle/profile/=/maker_id/RG012345.html',
    },
  )
  assert.deepEqual(
    formatCreatorLink({
      label: '',
      url: 'https://www.melonbooks.co.jp/circle/index.php?circle_id=98765',
    }),
    {
      site: 'Melonbooks',
      handle: 'circle 98765',
      href: 'https://www.melonbooks.co.jp/circle/index.php?circle_id=98765',
    },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://fantia.jp/fanclubs/12345' }),
    { site: 'Fantia', handle: 'fanclubs/12345', href: 'https://fantia.jp/fanclubs/12345' },
  )
  assert.deepEqual(
    formatCreatorLink({ label: '', url: 'https://www.example.org/creators/mizuno?ref=1' }),
    { site: 'example.org', handle: 'creators/mizuno', href: 'https://www.example.org/creators/mizuno?ref=1' },
  )
  assert.equal(formatCreatorLink({ label: 'XSS', url: 'javascript:alert(1)' }), null)
})

test('formatProfileAttribution summarizes single and mixed sources concisely', () => {
  assert.equal(formatProfileAttribution(baseProfile()), '')

  const singleUser = baseProfile({
    hasProfile: true,
    bio: 'bio',
    bioSource: 'user',
    bioSourceDetail: 'grok',
    bioUpdatedAt: '2026-11-27',
    links: [{ label: 'X', url: 'https://x.com/mizuno' }],
    linksSource: 'user',
    linksSourceDetail: 'grok',
    linksUpdatedAt: '2026-11-27',
  })
  assert.equal(formatProfileAttribution(singleUser), '资料来源：我的资料库（grok） · 2026-11-27')

  const ehtagOnly = baseProfile({
    hasProfile: true,
    links: [{ label: 'DLsite', url: 'https://www.dlsite.com/maniax/circle/profile/=/maker_id/RG012345.html' }],
    linksSource: 'ehtag',
    linksSourceDetail: 'ehtag',
    linksUpdatedAt: '2026-11-26T10:00:00Z',
  })
  assert.equal(formatProfileAttribution(ehtagOnly), '资料来源：EhTag 词库 · 2026-11-26')

  const mixed = baseProfile({
    hasProfile: true,
    bio: '用户简介',
    bioSource: 'user',
    bioSourceDetail: 'grok',
    bioUpdatedAt: '2026-11-27',
    avatarUrl: '/api/rr/v1/creator-profiles/avatars/abc',
    avatarSource: 'pixiv',
    avatarSourceDetail: 'pixiv',
    avatarUpdatedAt: '2026-11-26T12:00:00Z',
  })
  assert.equal(formatProfileAttribution(mixed), '资料来源：简介：我的资料库 · 头像：Pixiv · 2026-11-27')
})

test('formatCandidateReasons renders match reasons and circle context', () => {
  const cand: ProfileCandidate = {
    tag: 'kuroi kuro',
    name: '黒井くろ',
    intro: 'intro',
    links: [],
    avatarUrl: null,
    hasAvatar: true,
    reasons: ['exact_name', 'shared_circle'],
    sharedCircles: ['くろねこ屋'],
    hasPixiv: true,
    hasX: true,
  }
  assert.equal(
    formatCandidateReasons(cand, 'author'),
    '名字完全一致 · 有 Pixiv、X · 词库含社团「くろねこ屋」',
  )

  const weak: ProfileCandidate = {
    tag: 'kuroi',
    name: '黒井',
    intro: '',
    links: [],
    avatarUrl: null,
    hasAvatar: false,
    reasons: ['similar_name'],
    sharedCircles: [],
    hasPixiv: false,
    hasX: false,
  }
  assert.equal(formatCandidateReasons(weak, 'author'), '名字相近 · 没有共同社团')
})
