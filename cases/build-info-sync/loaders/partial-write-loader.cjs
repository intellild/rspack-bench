module.exports = function partialWriteBuildInfoLoader(source) {
  const buildInfo = this._module.buildInfo;
  if (buildInfo.f0 !== 'initial') {
    throw new Error(`Unexpected seeded buildInfo in ${this.resourcePath}`);
  }
  buildInfo.f0 = 'updated';
  return source;
};
