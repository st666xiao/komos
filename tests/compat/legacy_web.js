async page => {
  const config = /* CONFIG */ {};
  const events = [];
  const steps = [];
  const report = (step, details) => steps.push({step, ...details});
  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };
  page.on('response', response => {
    const {pathname} = new URL(response.url());
    if (/^\/(api|sse|actuator)\//.test(pathname)) {
      events.push({
        method: response.request().method(),
        path: pathname,
        status: response.status(),
      });
    }
  });
  page.on('pageerror', error => report('pageerror', {message: error.message}));
  page.on('console', message => {
    if (message.type() === 'error') {
      report('console', {message: message.text(), url: message.location().url});
    }
  });

  const waitFor = (path, method = 'GET', predicate = () => true) =>
    page.waitForResponse(response =>
      new URL(response.url()).pathname === path && response.request().method() === method
        && predicate(response.request()),
    );
  const get = path => page.request.get(config.origin + path);
  const bookPath = '/book/' + config.book;
  const seriesPath = '/series/' + config.series;
  const readerPath = bookPath + '/read';
  const bookApi = '/api/v1/books/' + config.book;
  const privateBook = '/api/v1/books/' + config.privateBook;
  const seriesTab = '/libraries/' + config.library + '/series';
  const openReader = async () => {
    // The icon overlay also links here. The title identifies the visible Read control.
    await page.locator('a[href="' + readerPath + '"][title]').first().click();
  };
  const checkPage = async (number, color) => {
    await page.waitForURL(url =>
      url.pathname === readerPath && url.searchParams.get('page') === String(number),
    );
    const alt = 'Page ' + number;
    await page.waitForFunction(alt => [...document.images].some(img => {
      if (img.alt !== alt || !img.complete || img.naturalWidth !== 320) return false;
      const rect = img.getBoundingClientRect();
      const center = (rect.left + rect.right) / 2;
      return rect.height > 0 && Math.abs(center - innerWidth / 2) < innerWidth * 0.03;
    }), alt);
    const pixel = await page.getByRole('img', {name: alt, exact: true}).first().evaluate(img => {
      const canvas = document.createElement('canvas');
      canvas.width = 1;
      canvas.height = 1;
      const ctx = canvas.getContext('2d');
      ctx.drawImage(img, 0, 0, 1, 1);
      return [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3);
    });
    assert(pixel.join() === color.join(), 'Wrong image for page ' + number + ': ' + pixel);
    report('rendered', {page: number, pixel, url: page.url()});
  };
  const turn = async (key, number, color) => {
    const saved = waitFor(bookApi + '/read-progress', 'PATCH',
      request => request.postDataJSON()?.page === number,
    );
    await page.keyboard.press(key);
    await checkPage(number, color);
    assert((await saved).status() === 204, 'Reading progress update failed');
  };

  page.setDefaultTimeout(12000);
  try {
    await page.goto(config.origin);
    await page.getByRole('textbox', {name: 'Email'}).fill(config.email);
    await page.getByRole('textbox', {name: 'Password'}).fill(config.password);
    await page.getByRole('button', {name: 'Sign in'}).click();
    await page.waitForURL('**/dashboard');
    const account = await (await get('/api/v2/users/me')).json();
    const libraries = await (await get('/api/v1/libraries')).json();
    assert(account.email === config.email && !account.roles.includes('ADMIN'), 'Expected regular account');
    assert(libraries.length === 1 && libraries[0].id === config.library, 'Wrong library scope');
    await page.locator('header button').first().click();
    await page.getByRole('link', {name: 'Shelf A', exact: true}).waitFor();
    assert(await page.getByRole('link', {name: 'Shelf B', exact: true}).count() === 0, 'Private library link visible');

    const denied = {};
    for (const [kind, path] of Object.entries({
      library: '/api/v1/libraries/' + config.privateLibrary,
      series: '/api/v1/series/' + config.privateSeries,
      book: privateBook,
      page: privateBook + '/pages/1',
    })) {
      denied[kind] = (await get(path)).status();
      assert(denied[kind] === 403, 'Permission missing for ' + kind);
    }
    report('permissions', {roles: account.roles, libraries: libraries.map(item => item.name), denied});

    await page.getByRole('link', {name: 'Shelf A', exact: true}).click();
    const grouped = waitFor('/api/v1/series/list/alphabetical-groups', 'POST');
    await page.getByRole('link', {name: 'Series', exact: true}).click();
    await page.waitForURL(url => url.pathname === seriesTab);
    const groups = await grouped;
    assert(groups.status() === 200, 'Alphabetical groups failed');
    const data = await groups.json();
    assert(data.length === 1 && data[0].group === 'f' && data[0].count === 1, 'Wrong groups');
    const letter = page.getByRole('button', {name: 'F', exact: true});
    const filtered = waitFor('/api/v1/series/list', 'POST',
      request => request.postData()?.includes('"beginsWith"'),
    );
    await letter.click();
    const list = await filtered;
    assert(list.status() === 200, 'Letter filter failed');
    const {content} = await list.json();
    assert(content.length === 1 && content[0].id === config.series, 'Wrong letter filter result');
    await page.getByRole('link', {name: 'First Series', exact: true}).click();
    await page.waitForURL('**' + seriesPath);
    assert(await page.getByText('Second Series', {exact: true}).count() === 0, 'Private series visible');
    report('series', {tab: seriesTab, groups: data, series: seriesPath});

    await page.getByRole('link', {name: /Issue 2/}).click();
    await page.waitForURL('**' + bookPath);
    await openReader();
    await checkPage(1, config.colors[0]);
    await turn('ArrowRight', 2, config.colors[1]);
    await page.keyboard.press('Escape');
    await page.waitForURL('**' + bookPath);
    const progress = (await (await get(bookApi)).json()).readProgress;
    assert(progress.page === 2 && !progress.completed, 'Server did not retain page 2');
    report('closed', {url: page.url(), savedPage: progress.page});

    await openReader();
    await checkPage(2, config.colors[1]);
    report('restored', {page: 2});
    await turn('ArrowRight', 3, config.colors[2]);
    const finalProgress = (await (await get(bookApi)).json()).readProgress;
    assert(finalProgress.page === 3 && finalProgress.completed, 'Book was not marked read');
    await page.screenshot({path: 'reader-page-3.png'});
    report('complete', {pages: [1, 2, 3], restoredPage: 2});
    return {ok: true, steps, events};
  } catch (error) {
    return {ok: false, error: String(error), steps, events};
  }
}
