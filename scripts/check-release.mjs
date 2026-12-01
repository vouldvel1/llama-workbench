import {readFile} from 'node:fs/promises';
const pkg=JSON.parse(await readFile(new URL('../package.json',import.meta.url),'utf8'));
if(process.env.RELEASE_TAG!=='v'+pkg.version)throw Error('Tag must match package.json version.');
for(const file of ['README.md','install.ps1','install.sh']){
 const text=await readFile(new URL('../'+file,import.meta.url),'utf8');
 if(text.includes('__GITHUB_REPOSITORY__'))throw Error('Configure the GitHub repository in '+file+' before releasing.');
}
console.log('Release metadata verified.');
