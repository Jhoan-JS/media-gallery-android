package local.ttlab.gallery;
import android.content.Context;
import java.text.DateFormatSymbols;
import java.util.Arrays;
import java.util.Locale;
/** Immutable monthly offsets; no catalogue rows or database work on the scroll thread. */
final class DateSections {
 static final DateSections EMPTY=new DateSections(new String[0],new int[0]);
 private final String[] months;
 final int[] starts;final int total;
 DateSections(String[] months,int[] counts){
  if(months==null||counts==null||months.length!=counts.length)throw new IllegalArgumentException("Índice mensual inválido");
  this.months=months.clone();starts=new int[months.length];long sum=0;
  for(int n=0;n<counts.length;n++){if(counts[n]<=0||months[n]==null||sum+counts[n]>Integer.MAX_VALUE)throw new IllegalArgumentException("Índice mensual inválido");starts[n]=(int)sum;sum+=counts[n];}
  total=(int)sum;
 }
 String[] labels(Context context) {
  return labels(context.getResources().getConfiguration().getLocales().get(0),context.getString(R.string.undated_item));
 }
 String[] labels(Locale locale,String noDate) {
  String[] labels=new String[months.length];
  String[] names=DateFormatSymbols.getInstance(locale).getShortMonths();
  for(int n=0;n<months.length;n++){
   String key=months[n];
   int month=key.matches("[0-9]{4}-[0-9]{2}")?Integer.parseInt(key.substring(5)):0;
   labels[n]=month>=1&&month<=12?names[month-1]+" "+key.substring(0,4):noDate;
  }
  return labels;
 }
 int position(int section){return starts.length==0?0:starts[Math.max(0,Math.min(section,starts.length-1))];}
 int section(int position){if(starts.length==0)return 0;int index=Arrays.binarySearch(starts,Math.max(0,position));return index>=0?index:Math.max(0,-index-2);}
}
