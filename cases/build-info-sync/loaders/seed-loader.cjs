module.exports = function seedBuildInfoLoader(source) {
  const buildInfo = this._module.buildInfo;
  buildInfo.f0 = 'initial';
  buildInfo.f1 = 'payload-alpha-0123456789';
  buildInfo.f2 = 'payload-beta-0123456789';
  buildInfo.f3 = 42;
  buildInfo.f4 = true;
  buildInfo.f5 = ['item-a', 'item-b', 'item-c', 'item-d'];
  buildInfo.meta = {
    resource: this.resourcePath,
    tags: ['client', 'component', 'tracked'],
    version: 1,
  };
  buildInfo.flags = {
    hasClientDirective: true,
    hasHashbang: true,
    stage: 'seed',
  };
  return source;
};
