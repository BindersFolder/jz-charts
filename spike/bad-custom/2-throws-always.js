// Broken on purpose: calc always throws (registerIndicator's trial run catches it and refuses the file).
export default {
  name: 'Throws always',
  calc(bars, p, ta) {
    throw new Error('boom from calc');
  },
};
