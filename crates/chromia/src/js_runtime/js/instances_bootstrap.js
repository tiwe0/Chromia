/**
 * Instance bootstrap — creates the base instances of standard browser objects.
 * Runs early so that subsequent bootstraps (like dom) can reference them.
 */
((globalThis) => {
    if (!globalThis.navigator) {
        globalThis.navigator = Object.create(globalThis.Navigator.prototype);
    }
    if (!globalThis.screen) {
        globalThis.screen = Object.create(globalThis.Screen.prototype);
    }
})(globalThis);
