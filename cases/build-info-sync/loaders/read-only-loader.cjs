module.exports = function readOnlyBuildInfoLoader(source) {
  const buildInfo = this._module.buildInfo;
  if (buildInfo.f0 !== 'initial' || buildInfo.f3 !== 42) {
    throw new Error(`Unexpected seeded buildInfo in ${this.resourcePath}`);
  }
  return source;
};
